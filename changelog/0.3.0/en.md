# Changelog — 0.3.0

## New features

- Added `lumen-net` (`#![forbid(unsafe_code)]`): bounded HTTP/1.1 and fail-closed TLS 1.2/1.3 client powered by `rustls` (`0.23.46`) and Mozilla CA trust anchors (`webpki-roots` `1.0.11`), enforcing strict certificate validation, bounded `gzip`/`deflate` response inflation, redirect caps, connect/read timeouts, and URL/origin policy blocking `file://` access from `http://`/`https://` origins.
- Added network resource limits to `lumen-limits` (`max_url_bytes`, `max_http_header_bytes`, `max_http_headers`, `max_http_body_bytes`, `max_redirects`, `max_subresources_per_document`, `net_connect_timeout_ms`, and `net_read_timeout_ms`) along with corresponding `LimitKind` variants.
- Added `Subsystem::Net` (`"net"`) to `lumen-error` for four-tier sanitized network and TLS error logging with automatic redaction of URL credentials, authorization/cookie headers, and bearer/secret tokens.
- Added `<link rel="stylesheet">` extraction (`StylesheetSource` in `lumen-dom` and `lumen-html`) and bounded remote stylesheet and `<img src>` subresource loading in `lumen-engine` capped by `max_subresources_per_document`.
- Added `http://` and `https://` URL support to `lumen-cli render` and `lumen-cli open` alongside local HTML files.

## Improvements

- Extended `lumen-ipc` with `HostToNet::CancelFetch` and `NetToHost::FetchError` and bounded `LIPC` roundtrip framing tests.
- Refactored `lumen-image` DEFLATE decompression to expose `inflate_zlib_bounded`, `inflate_raw_deflate_bounded`, and `compress_raw_deflate_fixed` helpers reused by `lumen-net` with `0` extra dependencies.
- Updated `DEPENDENCIES.md` with exact versions, authors, SPDX licenses, and verbatim copyright notices for `rustls`, `webpki-roots`, and all locked transitive and build-time packages while preserving `0` external dependencies across all `14` other workspace crates.
- Updated `UNSAFE_AUDIT.md` (`14` of `15` workspace crates `#![forbid(unsafe_code)]`), `.github/workflows/ci.yml` (`lumen-net`-isolated dependency policy check and `< 8 MB` release binary gate), `README.md`, and synchronized bilingual documentation (`docs/en/` and `docs/pt-BR/`) for Milestone 3 (`0.3.0`).
