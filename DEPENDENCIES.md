# Dependencies & Third-Party Attribution

## AVIF images: AV1 still-picture decoder

AVIF stores its pixels as AV1 frames. `lumen-image` reads the AVIF container and converts the colors with its own code; the new boundary crate `crates/lumen-av1` decodes the AV1 frames through `heifer-av1-dec`. `lumen-av1` is the only crate that depends on it, only `lumen-image` depends on `lumen-av1`, and CI enforces both rules.

| Crate | Version | Authors / Maintainers | SPDX License | Repository | Role |
| :--- | :---: | :--- | :--- | :--- | :--- |
| `heifer-av1-dec` | `=1.9.0` | HarpeLm and the heifer contributors | `MIT OR Apache-2.0` | `https://github.com/HarpeLm/Heifer` | AV1 decoder in safe Rust, used for the pictures of AVIF images |

The crate forbids `unsafe` code, has no dependencies and no build script, and needs no system tool. The version is pinned exactly because the project is young: an update is a deliberate change that repeats the checks in [`UNSAFE_AUDIT.md`](UNSAFE_AUDIT.md).

Notice:

- **heifer-av1-dec (`1.9.0`) — `MIT OR Apache-2.0`:** `Copyright (c) 2026 heifer contributors`. The package builder copies both license files of the crate into `THIRD_PARTY_LICENSES`.

## Runtime 0.16.2: process allocator

The executables `LumenRuntime`, `LumenContent` and `lumen-cli` allocate memory through [mimalloc](https://github.com/microsoft/mimalloc). The script interpreter allocates and frees many small, short-lived blocks, which mimalloc serves faster than the platform heaps. The new boundary crate `crates/lumen-alloc` is the only crate that depends on it, and only those three executables depend on `lumen-alloc`. Every library crate, including everything an embedder links, keeps its previous dependency set and the embedder's own allocator. CI enforces both rules.

| Crate | Version | Authors / Maintainers | SPDX License | Repository | Role |
| :--- | :---: | :--- | :--- | :--- | :--- |
| `mimalloc` | `0.1.52` | Octavian Oncescu, Vincent Rouillé, Thom Chiovoloni | `MIT` | `https://github.com/purpleprotocol/mimalloc_rust` | Rust `GlobalAlloc` wrapper used by `lumen-alloc` (`default-features = false`) |
| `libmimalloc-sys` | `0.1.49` | Octavian Oncescu | `MIT` | `https://github.com/purpleprotocol/mimalloc_rust/tree/master/libmimalloc-sys` | Raw bindings; compiles the vendored mimalloc C library with `cc` at build time |
| mimalloc (C library, vendored in `libmimalloc-sys`) | `2.3.2` | Microsoft Corporation, Daan Leijen | `MIT` | `https://github.com/microsoft/mimalloc` | The allocator linked into the executables |

`libmimalloc-sys` builds the C library with `cc`, already locked as a build-time helper of `ring` (see below), so no other crate enters `Cargo.lock`.

Notices:

- **mimalloc C library (`2.3.2`) — `MIT`:** `Copyright (c) 2018-2025 Microsoft Corporation, Daan Leijen`. The full license text ships as [`packaging/common/licenses/mimalloc-LICENSE`](packaging/common/licenses/mimalloc-LICENSE).
- **`mimalloc` (`0.1.52`) and `libmimalloc-sys` (`0.1.49`) — `MIT`:** `Copyright 2019 Octavian Oncescu` (`LICENSE.txt` of each crate; the package builder copies both into `THIRD_PARTY_LICENSES`).

## Distribution preview 0.16.3

The release workflow uses the NuGet team's [NuGet/login action](https://github.com/NuGet/login/tree/8d196754b4036150537f80ac539e15c2f1028841) to obtain a short-lived publishing key. Its [Apache License 2.0](packaging/common/licenses/nuget-login-LICENSE) applies to this CI tool.

The runtime, updater and SDKs add no external Rust dependency. The updater verifies Ed25519 signatures through the existing rustls provider in `lumen-net`. The package builder includes a component inventory, upstream license files and the embedded data notices in each runtime archive.

Release tooling uses Inno Setup by Jordan Russell and Martijn Laan for the Windows installer and Python cryptography by the Python Cryptographic Authority for signing and verification tests. These are build tools. Their source packages are not shipped with the SDK. See the [Inno Setup license](packaging/common/licenses/inno-setup-license.txt) and [cryptography licenses](packaging/common/licenses/cryptography-LICENSE).

## Strict Dependency Policy

Lumen enforces a minimalist, security-audited dependency policy across all workspace crates:

1. **Zero External Dependencies in Milestones 1 & 2 (`0.1.0` & `0.2.0`) — Preserved Across `15` of `16` Crates Through Milestone 12 (`0.3.0`–`0.12.0`):**
   - All `15` non-network workspace crates (`lumen-limits`, `lumen-error`, `lumen-dom`, `lumen-html`, `lumen-css`, `lumen-script`, `lumen-font`, `lumen-image`, `lumen-display`, `lumen-layout`, `lumen-raster-cpu`, `lumen-ipc`, `lumen-window`, `lumen-engine`, and `lumen-cli`) declare **`0` external dependencies**.
   - Every core/content/script/IPC/window crate (`lumen-limits`, `lumen-error`, `lumen-dom`, `lumen-html`, `lumen-css`, `lumen-script`, `lumen-font`, `lumen-image`, `lumen-layout`, `lumen-display`, `lumen-raster-cpu`, `lumen-ipc`, `lumen-window`) operates purely on Rust `std` with **`0` direct or transitive external crates** in its dependency graph.
2. **Boundary-Isolated TLS Adoption in Milestone 3 (`v0.3.0`) & Preserved Through Milestone 12 (`v0.12.0`):**
   - Only **`lumen-net`** (`0.12.0`) adopts external dependencies (`rustls` and `webpki-roots`), keeping audited TLS 1.2/1.3 cryptography and Mozilla CA root certificates isolated strictly behind the network boundary and out of untrusted HTML, CSS, script, font, image, and layout engines.
   - `rustls` is configured minimally with `default-features = false, features = ["ring", "std", "tls12"]`.
   - **Milestones 4–12 (`v0.4.0`–`v0.12.0`) Introduce `0` Additional External Dependencies:** All CSS Grid, `<table>`, positioning & `z-index`, expanded CSS selectors (`:not(...)`, `:is(...)`, `:nth-child(...)`), `@media` queries & CSS custom properties (`var(--*)`), CSS math (`calc`/`min`/`max`/`clamp`), `linear-gradient()` & `radial-gradient()`, `object-fit`, `box-shadow` & `text-shadow`, 2D `transform`, virtual-clock `transition` & `@keyframes` `animation`, `@font-face` & `:active`/`::before`/`::after`, `<canvas>` 2D surfaces (`CanvasSurface`), inline `<svg>` vector rasterization, form controls (`<select>`/`<option>`, `<input type="radio">`), accessibility export (`build_accessibility_tree`), WPT reftest execution (`lumen-cli wpt`, `tests/wpt/`), OS-stream IPC (`OsIpcChannel`, `HostToNet::FetchRequest`), multi-process sandboxing (`SandboxSupervisor`, `lumen-cli worker`), dirty-tile compositing (`TileCompositor`), interactive HTTP (`CookieJar`, `HttpCache`, CORS `OPTIONS` preflight, custom `fetch()` methods/headers/body, `AbortController`/`AbortSignal`), and modern scripting (`class`/`extends`/`super`/`this`, `switch`, destructuring, spread, `Map`/`Set`, `Promise`/`async`/`await`, `innerHTML` via internal `lumen-html`, `Event`/`CustomEvent`) rely exclusively on Rust `std` and existing workspace crates, leaving the locked external crate graph in `Cargo.lock` unchanged (`15/16` crates at `0` external deps and `rustls` + `webpki-roots` confined solely to `lumen-net`).
3. **CI Verification:** On-demand CI runs (`workflow_dispatch`) execute `cargo metadata --format-version 1 --locked` across both `ubuntu-latest` and `windows-latest` to prove that all `15` other workspace crates declare `0` external dependencies, all core/content/script/IPC/window crates have `0` transitive external dependencies, and external packages in `Cargo.lock` enter exclusively through `lumen-net`.
4. **Reference Only What Is Used:** Documentation, manifests, and code comments reference **only** third-party crates actually adopted and locked in `Cargo.lock`.
5. **Mandatory Attribution & Licensing:** Every adopted direct, transitive, and build-time dependency locked in `Cargo.lock` is listed below with its exact version, authors/maintainers, SPDX license identifier, and copyright/attribution notices from its upstream license files.

---

## Dependency Overview — Milestone 12 (`0.12.0`)

| Scope | Direct External Crates | Transitive / Build External Crates | Notes |
| :--- | :---: | :---: | :--- |
| `15` Other Workspace Crates (`lumen-limits`, `lumen-error`, `lumen-dom`, `lumen-html`, `lumen-css`, `lumen-script`, `lumen-font`, `lumen-image`, `lumen-display`, `lumen-layout`, `lumen-raster-cpu`, `lumen-ipc`, `lumen-window`, `lumen-engine`, `lumen-cli`) | **0** | **0** (core/content/script/IPC/window crates) | `std` only (`0` new external crates added in `0.12.0`; `lumen-script` adds only an internal workspace dependency on `lumen-html`); interactive `fetch()`/`AbortController`/CORS preflight/`CookieJar`/`HttpCache`, `class`/`extends`/`switch`/destructuring/spread/`Map`/`Set`/`innerHTML`/`CustomEvent`, `:not()`/`:is()`/`:nth-child()`, `radial-gradient()`, `object-fit`, `<select>`/`radio`, `@font-face`, `async`/`await`, `@keyframes`, `box-shadow`/`text-shadow`, inline `<svg>`, 2D `transform`/`transition`, `localStorage`/`sessionStorage`, `<canvas>` 2D, `TileCompositor`, `@media` + `var(--*)`, `OsIpcChannel`, multi-process `SandboxSupervisor`, OS windowing, and all content/WPT subsystems use zero external crates |
| `lumen-net` (`0.12.0`) | **2** (`rustls`, `webpki-roots`) | **24** (locked in `Cargo.lock`: `21` runtime/target + `3` build-time) | Audited TLS 1.2/1.3 (`rustls` + `ring`) and CCADB CA root anchors (`webpki-roots`), isolated from content crates |

---

## Direct External Dependencies (`crates/lumen-net`)

| Crate | Version | Authors / Maintainers | SPDX License | Repository | Purpose in `lumen-net` |
| :--- | :---: | :--- | :--- | :--- | :--- |
| `rustls` | `0.23.46` | Joseph Birr-Pixton and `rustls` Contributors | `Apache-2.0 OR ISC OR MIT` | `https://github.com/rustls/rustls` | Modern TLS 1.2 / 1.3 client transport (`default-features = false, features = ["ring", "std", "tls12"]`) with strict fail-closed certificate validation |
| `webpki-roots` | `1.0.11` | `rustls` Project Contributors (data derived from Mozilla / Common CA Database) | `CDLA-Permissive-2.0` | `https://github.com/rustls/webpki-roots` | Compiled Mozilla CA trust anchor certificate store for Web PKI verification |

---

## Transitive Runtime & Target Dependencies (Locked via `lumen-net`)

All transitive runtime and platform-conditional crates below enter `Cargo.lock` strictly through `lumen-net` (`rustls` + `webpki-roots`):

| Crate | Version | Authors / Maintainers | SPDX License | Repository | Role in Dependency Graph |
| :--- | :---: | :--- | :--- | :--- | :--- |
| `rustls-webpki` | `0.103.16` | Brian Smith and `rustls/webpki` Contributors | `ISC` | `https://github.com/rustls/webpki` | X.509 certificate path building and DNS/IP validation for `rustls` |
| `rustls-pki-types` | `1.15.1` | Dirkjan Ochtman and `rustls` Contributors | `MIT OR Apache-2.0` | `https://github.com/rustls/pki-types` | Shared DER/PEM certificate and PKI trust-anchor types |
| `ring` | `0.17.14` | Brian Smith and `*ring*` Contributors | `Apache-2.0 AND ISC` | `https://github.com/briansmith/ring` | TLS cryptographic primitives (AEAD, ECDHE, RSA, ECDSA, SHA, HKDF, HMAC) |
| `untrusted` | `0.9.0` | Brian Smith | `ISC` | `https://github.com/briansmith/untrusted` | Zero-panic bounded input reader used by `ring` and `rustls-webpki` |
| `subtle` | `2.6.1` | Isis Agora Lovecruft, Henry de Valence | `BSD-3-Clause` | `https://github.com/dalek-cryptography/subtle` | Constant-time equality and conditional selection traits used by `rustls` |
| `zeroize` | `1.9.1` | The RustCrypto Project Developers | `Apache-2.0 OR MIT` | `https://github.com/RustCrypto/utils` | Memory zeroing on drop for TLS key material in `rustls` and `rustls-pki-types` |
| `once_cell` | `1.21.4` | Aleksey Kladov | `MIT OR Apache-2.0` | `https://github.com/matklad/once_cell` | Lazy initialization helper used by `rustls` |
| `getrandom` | `0.2.17` | The Rand Project Developers | `MIT OR Apache-2.0` | `https://github.com/rust-random/getrandom` | OS entropy interface used by `ring` |
| `cfg-if` | `1.0.5` | Alex Crichton | `MIT OR Apache-2.0` | `https://github.com/rust-lang/cfg-if` | Conditional compilation helper used by `ring` and `getrandom` |
| `libc` | `0.2.191` | The Rust Project Developers | `MIT OR Apache-2.0` | `https://github.com/rust-lang/libc` | POSIX/Unix C ABI constants and syscalls used by `ring` and `getrandom` on Unix targets |
| `wasi` | `0.11.1+wasi-snapshot-preview1` | The Cranelift Project Developers | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | `https://github.com/bytecodealliance/wasi` | Target-conditional dependency of `getrandom` (unused on Windows/Linux native builds) |
| `windows-sys` | `0.52.0` | Microsoft Corporation | `MIT OR Apache-2.0` | `https://github.com/microsoft/windows-rs` | Windows RNG/platform bindings used by `ring` on Windows targets |
| `windows-targets` | `0.52.6` | Microsoft Corporation | `MIT OR Apache-2.0` | `https://github.com/microsoft/windows-rs` | Windows import-library selector for `windows-sys` |
| `windows_aarch64_gnullvm` | `0.52.6` | Microsoft Corporation | `MIT OR Apache-2.0` | `https://github.com/microsoft/windows-rs` | Windows `aarch64-pc-windows-gnullvm` import library |
| `windows_aarch64_msvc` | `0.52.6` | Microsoft Corporation | `MIT OR Apache-2.0` | `https://github.com/microsoft/windows-rs` | Windows `aarch64-pc-windows-msvc` import library |
| `windows_i686_gnu` | `0.52.6` | Microsoft Corporation | `MIT OR Apache-2.0` | `https://github.com/microsoft/windows-rs` | Windows `i686-pc-windows-gnu` import library |
| `windows_i686_gnullvm` | `0.52.6` | Microsoft Corporation | `MIT OR Apache-2.0` | `https://github.com/microsoft/windows-rs` | Windows `i686-pc-windows-gnullvm` import library |
| `windows_i686_msvc` | `0.52.6` | Microsoft Corporation | `MIT OR Apache-2.0` | `https://github.com/microsoft/windows-rs` | Windows `i686-pc-windows-msvc` import library |
| `windows_x86_64_gnu` | `0.52.6` | Microsoft Corporation | `MIT OR Apache-2.0` | `https://github.com/microsoft/windows-rs` | Windows `x86_64-pc-windows-gnu` import library |
| `windows_x86_64_gnullvm` | `0.52.6` | Microsoft Corporation | `MIT OR Apache-2.0` | `https://github.com/microsoft/windows-rs` | Windows `x86_64-pc-windows-gnullvm` import library |
| `windows_x86_64_msvc` | `0.52.6` | Microsoft Corporation | `MIT OR Apache-2.0` | `https://github.com/microsoft/windows-rs` | Windows `x86_64-pc-windows-msvc` import library |

---

## Build-Time Helper Dependencies (Invoked Only by `ring`'s `build.rs`)

These crates execute strictly during compilation to assemble/compile `ring`'s C and assembly primitives and are **not** linked into Lumen runtime binaries:

| Crate | Version | Authors / Maintainers | SPDX License | Repository | Build-Time Role |
| :--- | :---: | :--- | :--- | :--- | :--- |
| `cc` | `1.11.1` | Alex Crichton and `cc-rs` Contributors | `MIT OR Apache-2.0` | `https://github.com/rust-lang/cc-rs` | Invokes the host C compiler/assembler for `ring` |
| `find-msvc-tools` | `0.1.15` | Alex Crichton and `cc-rs` Contributors | `MIT OR Apache-2.0` | `https://github.com/rust-lang/cc-rs` | Discovers MSVC toolchain executables for `cc` on Windows |
| `shlex` | `2.0.1` | Nicholas Allegra (comex), Fenhl, Adrian Taylor, Alex Touchet, Daniel Parks, Garrett Berg | `MIT OR Apache-2.0` | `https://github.com/comex/rust-shlex` | Shell-style argument splitting helper used by `cc` |

---

## Third-Party Copyright & License Notices

All adopted third-party crates use permissive licenses compatible with Lumen's `Apache-2.0` license (`Apache-2.0`, `MIT`, `ISC`, `BSD-3-Clause`, `CDLA-Permissive-2.0`, and `Apache-2.0 WITH LLVM-exception`). Verbatim upstream attribution and copyright notices preserved from each package's license files:

- **`rustls` (`0.23.46`) — `Apache-2.0 OR ISC OR MIT`**
  - `Copyright (c) 2016, Joseph Birr-Pixton <jpixton@gmail.com>` (`LICENSE-ISC`, `LICENSE-MIT`, `LICENSE-APACHE`).
- **`webpki-roots` (`1.0.11`) — `CDLA-Permissive-2.0`**
  - Licensed under the **Community Data License Agreement – Permissive – Version 2.0** (`LICENSE`). Derived work of **Common CA Database (CCADB)** root certificate data provided under CCADB Data Usage Terms (`README.md`).
- **`rustls-webpki` (`0.103.16`) — `ISC`**
  - `Copyright 2015 Brian Smith.` (`LICENSE`, ISC-style terms).
- **`rustls-pki-types` (`1.15.1`) — `MIT OR Apache-2.0`**
  - `Copyright (c) 2023 Dirkjan Ochtman <dirkjan@ochtman.nl>` (`LICENSE-MIT`, `LICENSE-APACHE`).
- **`ring` (`0.17.14`) — `Apache-2.0 AND ISC`**
  - Original `*ring*` code (`LICENSE-other-bits`): `Copyright 2015-2025 Brian Smith.` (ISC license).
  - BoringSSL-derived C/assembly code (`LICENSE-BoringSSL`): licensed under `Apache-2.0` and `ISC` (including non-compiled test support notices for `Copyright (c) 2009 The Go Authors. All rights reserved.` and `Copyright 2015 The Chromium Authors. All rights reserved.`).
  - `third_party/fiat/LICENSE`: `Copyright 2015-2020 the fiat-crypto authors` (`Apache-2.0`).
  - `src/polyfill/once_cell/LICENSE-{APACHE,MIT}`: `Apache-2.0 OR MIT`.
- **`untrusted` (`0.9.0`) — `ISC`**
  - `Copyright 2015-2016 Brian Smith.` (`LICENSE.txt`).
- **`subtle` (`2.6.1`) — `BSD-3-Clause`**
  - `Copyright (c) 2016-2017 Isis Agora Lovecruft, Henry de Valence. All rights reserved.`
  - `Copyright (c) 2016-2024 Isis Agora Lovecruft. All rights reserved.` (`LICENSE`).
- **`zeroize` (`1.9.1`) — `Apache-2.0 OR MIT`**
  - `Copyright (c) 2018-2026 The RustCrypto Project Developers` (`LICENSE-MIT`, `LICENSE-APACHE`).
- **`once_cell` (`1.21.4`) — `MIT OR Apache-2.0`**
  - Authored by `Aleksey Kladov <aleksey.kladov@gmail.com>`; dual-licensed under `MIT` and `Apache-2.0` (`LICENSE-MIT`, `LICENSE-APACHE`).
- **`getrandom` (`0.2.17`) — `MIT OR Apache-2.0`**
  - `Copyright (c) 2018-2024 The rust-random Project Developers`
  - `Copyright (c) 2014 The Rust Project Developers` (`LICENSE-MIT`, `LICENSE-APACHE`).
- **`cfg-if` (`1.0.5`) — `MIT OR Apache-2.0`**
  - `Copyright (c) 2014 Alex Crichton` (`LICENSE-MIT`, `LICENSE-APACHE`).
- **`libc` (`0.2.191`) — `MIT OR Apache-2.0`**
  - `Copyright (c) The Rust Project Developers` (`LICENSE-MIT`, `LICENSE-APACHE`).
- **`wasi` (`0.11.1+wasi-snapshot-preview1`) — `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT`**
  - Authored by `The Cranelift Project Developers`; licensed under `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` (`LICENSE-Apache-2.0_WITH_LLVM-exception`, `LICENSE-APACHE`, `LICENSE-MIT`).
- **`windows-sys` (`0.52.0`), `windows-targets` (`0.52.6`), and `windows_*` (`0.52.6`) — `MIT OR Apache-2.0`**
  - `Copyright (c) Microsoft Corporation.` (`license-mit`, `license-apache-2.0`).
- **`cc` (`1.11.1`) and `find-msvc-tools` (`0.1.15`) — `MIT OR Apache-2.0`**
  - `Copyright (c) 2014 Alex Crichton` (`LICENSE-MIT`, `LICENSE-APACHE`).
- **`shlex` (`2.0.1`) — `MIT OR Apache-2.0`**
  - `Copyright (c) 2015 Nicholas Allegra (comex).` (`LICENSE-APACHE`, `LICENSE-MIT`).

---

## Third-Party Data (Embedded, No Crate Dependency)

- **Brotli static dictionary** — `crates/lumen-compress/src/brotli/dictionary.bin` (122,784 bytes, CRC-32 `0x5136CB04`, the dictionary of RFC 7932 Appendix A), taken from the Brotli project (`https://github.com/google/brotli`, file `c/common/dictionary.bin`).
  - License: **`MIT`** — `Copyright (c) 2009, 2010, 2013-2016 by the Brotli Authors.` The full license text ships next to the file as `crates/lumen-compress/src/brotli/LICENSE-brotli`.
- **VP8 decoder tables** — `crates/lumen-image/src/webp/vp8_tables.rs` (default and update coefficient probabilities, key-frame sub-block mode probabilities, DC/AC dequantization tables), transcribed from **RFC 6386** (*VP8 Data Format and Decoding Guide*, J. Bankoski et al., IETF, 2011), whose reference decoder source is licensed **`BSD-3-Clause`** — `Copyright (c) 2010, 2011, Google Inc. All rights reserved.` The full license text ships next to the file as `crates/lumen-image/src/webp/LICENSE-vp8-tables`.
- **Unicode identifier ranges** — `crates/lumen-script/src/ident_chars.rs` (the `Mn`, `Mc` and `Pc` general categories and `Other_ID_Continue`, used for JavaScript `ID_Continue`), derived from the **Unicode Character Database** version 14.0.0 (`https://www.unicode.org/ucd/`).
  - License: **`Unicode-3.0`** (Unicode License V3) — `Copyright © 1991-2026 Unicode, Inc.` The full license text ships next to the file as `crates/lumen-script/src/LICENSE-unicode`.
- **Unicode script tables** — `crates/lumen-script/src/regex_unicode/scripts.rs` (the `Script` and `Script_Extensions` properties and their aliases, used by `\p{Script=...}` in regular expressions), generated by `tools/unicode/gen_regex_scripts.py` from `Scripts.txt`, `ScriptExtensions.txt` and `PropertyValueAliases.txt` of the **Unicode Character Database** version 18.0.0 (`https://www.unicode.org/ucd/`).
  - License: **`Unicode-3.0`** (Unicode License V3) — `Copyright © 1991-2026 Unicode, Inc.` The full license text ships as `crates/lumen-script/src/LICENSE-unicode`.
- **Unicode property tables** — `crates/lumen-script/src/regex_unicode/properties.rs` (every `General_Category` value and the binary properties ECMAScript regular expressions accept, with their aliases, used by `\p{...}`), generated by `tools/unicode/gen_regex_properties.py` from `PropList.txt`, `DerivedCoreProperties.txt`, `DerivedNormalizationProps.txt`, `PropertyAliases.txt`, `PropertyValueAliases.txt`, `extracted/DerivedGeneralCategory.txt`, `extracted/DerivedBinaryProperties.txt` and `emoji/emoji-data.txt` of the **Unicode Character Database** version 18.0.0 (`https://www.unicode.org/ucd/`).
  - License: **`Unicode-3.0`** (Unicode License V3) — `Copyright © 1991-2026 Unicode, Inc.` The full license text ships as `crates/lumen-script/src/LICENSE-unicode`.
- The WebP lossless short-distance table (`DISTANCE_MAP` in `crates/lumen-image/src/webp/lossless.rs`) is transcribed from **RFC 9649** (*WebP Image Format*, J. Zern, P. Massimino and J. Alakuijala, IETF, 2024).
- The Brotli decoder's other constant tables (context lookup tables, word transforms, length and block-count codes in `crates/lumen-compress/src/brotli/tables.rs`) are transcribed from the text of **RFC 7932** (*Brotli Compressed Data Format*, J. Alakuijala and Z. Szabadka, IETF, 2016).

---

## Internal Workspace Crates (`0.12.0`)

### `15` Workspace Crates with `0` External Dependencies

- `lumen-limits` (`0.12.0`) — `std` only (`0` external crates)
- `lumen-error` (`0.12.0`) — `lumen-limits` (`0` external crates)
- `lumen-dom` (`0.12.0`) — `lumen-limits`, `lumen-error` (`0` external crates)
- `lumen-html` (`0.12.0`) — `lumen-limits`, `lumen-error`, `lumen-dom` (`0` external crates)
- `lumen-css` (`0.12.0`) — `lumen-limits`, `lumen-error`, `lumen-dom` (`0` external crates)
- `lumen-script` (`0.12.0`) — `lumen-limits`, `lumen-error`, `lumen-dom`, `lumen-html`, `lumen-css` (`0` external crates; `lumen-html` added as an internal workspace dependency in M12 for bounded `innerHTML` parsing)
- `lumen-compress` (`0.16.3`) — `lumen-error` (`0` external crates; embeds the Brotli static dictionary, see *Third-Party Data* below)
- `lumen-font` (`0.12.0`) — `lumen-limits`, `lumen-error`, `lumen-compress` (`0` external crates)
- `lumen-image` (`0.12.0`) — `lumen-limits`, `lumen-error`, `lumen-compress` (`0` external crates)
- `lumen-display` (`0.12.0`) — `lumen-limits`, `lumen-error` (`0` external crates)
- `lumen-layout` (`0.12.0`) — `lumen-limits`, `lumen-error`, `lumen-dom`, `lumen-css`, `lumen-font`, `lumen-display` (`0` external crates)
- `lumen-raster-cpu` (`0.12.0`) — `lumen-limits`, `lumen-error`, `lumen-display`, `lumen-font` (`0` external crates)
- `lumen-ipc` (`0.12.0`) — `lumen-limits`, `lumen-error`, `lumen-display` (`0` external crates)
- `lumen-window` (`0.12.0`) — `lumen-limits`, `lumen-error`, `lumen-display` (`0` external crates; direct OS interfaces via Win32 FFI on Windows and safe X11 over `UnixStream` on Linux)
- `lumen-engine` (`0.12.0`) — internal `lumen-*` pipeline crates (`0` direct external crates)
- `lumen-cli` (`0.12.0`) — internal `lumen-*` host/CLI crates (`0` direct external crates)

### Network Boundary Crate (`2` Audited External Dependencies)

- `lumen-net` (`0.12.0`) — `lumen-limits`, `lumen-error`, `lumen-compress`, `rustls` (`0.23.46`), `webpki-roots` (`1.0.11`)

---

## Future Evaluation Policy (Post-M12)

Milestone 12 (`0.12.0`) added **`0` new external dependencies** (all interactive HTTP `fetch()`/`AbortController`/CORS `OPTIONS` preflight/`CookieJar`/`HttpCache`, `class`/`extends`/`super`/`this`/`switch`/destructuring/spread/`Map`/`Set`/`innerHTML`/`Event`/`CustomEvent`, `:not(...)`/`:is(...)`/`:nth-child(...)`, `radial-gradient(...)`, `object-fit`, and `<select>`/`<option>`/`<input type="radio">` features across `lumen-net` / `lumen-ipc` / `lumen-script` / `lumen-html` / `lumen-dom` / `lumen-css` / `lumen-layout` / `lumen-engine` use Rust `std` and workspace crates only, with `lumen-script` adding only an internal workspace dependency on `lumen-html`). When post-M12 phases evaluate adopting any additional external components (for example, hardware GPU backend bindings), each candidate must pass:

- **License Compatibility:** Compatible with `Apache-2.0` without conflicting copyleft obligations on core crates.
- **Minimal Attack Surface:** Small transitive dependency tree, active maintenance, and explicit audit of any `unsafe` usage in [`UNSAFE_AUDIT.md`](UNSAFE_AUDIT.md).
- **Process Boundary Isolation:** Any component requiring OS bindings, graphics driver handles, or TLS/network I/O lives in dedicated host/network/sandbox boundary crates rather than untrusted content parsing crates.
- **Immediate Registration:** Before merging any adopted dependency, its exact crate name, version, authors, license, copyright notice, and architectural justification are recorded here in `DEPENDENCIES.md`.
