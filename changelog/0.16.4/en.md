# 0.16.4

## New features

- Scripts can navigate the page by setting `location.href`, `window.location`, `location.pathname`, or `location.search`, or by calling `location.assign()`, `location.replace()`, or `location.reload()`. `location.replace()` replaces the current history entry instead of adding a back-stack entry, cross-origin navigations are supported without spoofing the current document's location or origin, and same-document `#fragment` changes scroll without reloading.
- Writing `media.mediaText` (or calling `appendMedium()` / `deleteMedium()`) on a `<style>`/`<link>` stylesheet or on a `@media` rule now updates the sheet and re-renders the page.
- Rules of constructed `new CSSStyleSheet()` sheets (`sheet.cssRules[i].style`, `selectorText`, `media.mediaText`, and `sheet.disabled`) are now live and update the rendered page when adopted into `document.adoptedStyleSheets` or a shadow root.
- SVG `<text>` and `<tspan>` now support per-character `x`, `y`, `dx`, `dy`, and `rotate` lists, `<textPath>` (with referenced `#id` shapes/paths, inline `path`, `startOffset`, `text-anchor`, and `side="right"`), and `<text>` inside standalone SVG files used as images (`<img>`, CSS `background-image`).
- CSS intrinsic sizing keywords `min-content`, `max-content`, and `fit-content` now work on `width`, `min-width`, `max-width`, `height`, `min-height`, and `max-height` (including `-webkit-`/`-moz-` aliases), and are serialized by `getComputedStyle`. Horizontal grid tracks with `width: max-content` (such as GitHub's stat marquee cards) no longer crush `overflow-wrap: anywhere` items down to one character per line.

## Improvements

- Asynchronous `XMLHttpRequest` requests now run on bounded background workers when interactive fetch is enabled (matching `fetch()`), and `lumen-cli render --settle` enables non-blocking background `fetch()` and async `XMLHttpRequest` so slow or concurrent script requests no longer stall page capture.
- `lumen-net` now uses HTTP/1.1 `Connection: keep-alive` with a bounded per-`(scheme, host, port)` idle connection pool (at most 32 idle sockets total, 6 per host, 25 s TTL, with automatic silent retry on stale sockets for idempotent requests and `TCP_NODELAY`), eliminating repeated TCP/TLS handshakes on pages that load many scripts or modules from the same host.
- `TypeError` and `RangeError` feature-detection probes caught inside `try`/`catch` (typed array constructors/methods, `Reflect`, `Array.prototype.sort`/`with`, `String.prototype.startsWith`/`includes`/`endsWith`, `Number.prototype.toFixed`/`toPrecision`) are now recorded as low-severity diagnostics (`SCRIPT_TYPE_IN_TRY` / `SCRIPT_RANGE_IN_TRY`) instead of medium-severity errors, while uncaught errors stay medium-severity.
- Background `fetch()` and async `XMLHttpRequest` requests now share a bounded worker pool (up to 8 OS threads with a bounded job queue up to `max_subresources_per_document`), so pages firing more than 8 concurrent requests (such as `python.org` and `docker.com`) queue cleanly instead of failing with `FETCH_BUSY`.
- JavaScript syntax errors now include a sanitized summary of the unexpected token (never logging raw string literals) to make parser failures easier to diagnose.

## Fixes

- Web fonts (`@font-face`) and CSS images (`background-image`, `mask-image`, `list-style-image`) loaded from an external stylesheet now send the stylesheet's URL as their `Referer` instead of the page URL.
- After `history.pushState()`, `history.replaceState()`, or `history.go()`, subsequent `fetch()`, `XMLHttpRequest`, image loads, and navigations use the updated document URL as their `Referer` instead of the initial load URL.
- `<style>` elements inside connected or detached `ShadowRoot`s now expose a live `.sheet`, fixing `CSSStyleSheet` adoption across multiple shadow roots on web-component-heavy sites (such as Microsoft and MDN).
- GIF frames without a global or local color table (such as 1×1 transparent spacer GIFs) now decode with a default monochrome palette per GIF89a instead of failing with `IMAGE_INVALID_GIF`.
- `yield*` and `yield` followed by an identifier named `of` (such as minified `yield* of(...)` on `nodejs.org`) now parse properly instead of failing with a syntax error.
- Assignments to `super.prop` and `super[key]` (such as in ES6 subclasses on `docker.com`) now parse and execute properly instead of failing with `invalid left-hand side in assignment expression`.
- Added the `SVGAnimatedString` (and companion `SVGAnimated*`) DOM interfaces, fixing `ReferenceError: SVGAnimatedString is not defined` on Vue 3 apps (such as `vuejs.org`).
- Idle keep-alive sockets closed by the peer without TLS `close_notify` now retry silently without logging spurious `HTTP_READ_FAILED` errors, and close-delimited TLS responses ending with `UnexpectedEof` complete cleanly (fixing errors on `go.dev` and `docker.com`).
