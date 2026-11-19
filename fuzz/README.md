# Lumen Deterministic Fuzzing Harness

This directory holds the seed corpus and documentation for Lumen's deterministic, in-tree mutation fuzzing suite (`crates/lumen-engine/tests/fuzz_smoke.rs`).

## Design Goals

- **Zero External Dependencies:** Runs purely on the Rust standard library and workspace crates without requiring external instrumentation tools.
- **Bitwise Reproducibility:** All mutations are driven by a fixed-seed `XorShift64` pseudo-random number generator (`0x4C55_4D45_4E5F_4655`), ensuring every failure is deterministically reproducible across Windows and Linux.
- **Isolated Error Logging:** Every test target installs `lumen_error::ScopedThreadLogDir::new_temp(...)` so error-path records remain isolated inside temporary directories and never leave `.jsonl` files in the repository or user configuration paths.
- **Zero-Panic Guarantee:** Untrusted, truncated, oversized, and malformed inputs must fail gracefully with structured `LumenError` values or clean truncation under `lumen_limits::ResourceLimits`—never via panics, integer overflows, or unbounded allocations.

## Fuzz Targets & Coverage

`crates/lumen-engine/tests/fuzz_smoke.rs` executes at least 200 mutated iterations per target across all five parser and binary boundary surfaces:

1. **HTML5 Tokenizer & Tree Builder (`lumen_html::parse_html`):**
   - Mutated UTF-8 and lossy random byte streams, repeated unclosed start tags, orphan end tags, deeply nested element chains, malformed character entities, and oversized attribute payloads.
2. **CSS3 Stylesheet & Inline Parser (`lumen_css::parse_stylesheet`):**
   - Mutated rule blocks, nested unmatched braces, unclosed comments and quoted strings, oversized selector chains, unknown properties, `@media` blocks, and resource-limit boundaries.
3. **TrueType / SFNT Binary Font Reader (`lumen_font::Font::from_ttf_bytes`):**
   - Byte-level mutations, truncations, table directory corruptions, and contour/point bound stress starting from `Font::builtin_test_font_bytes()`, plus raw random binary inputs and `fuzz/corpus/font/` seeds.
4. **Display List Binary Decoder (`lumen_display::DisplayList::decode_binary`):**
   - Mutated `LDIS` headers, inflated item/glyph counts, unknown display item tags, invalid Unicode scalar values, mismatched pixel/coverage buffer lengths, non-finite floats, and truncated payloads.
5. **Typed IPC Frame Decoders (`lumen_ipc::decode_content_to_host` & `lumen_ipc::decode_host_to_content`):**
   - Mutated `LIPC` frame envelopes, invalid magic bytes, declared length mismatches, unknown message tags, corrupted nested `DisplayList` frames, invalid UTF-8 strings, and trailing garbage bytes.

## Seed Corpus Layout

- `fuzz/corpus/html/` — Minimal valid and malformed HTML5 seed documents.
- `fuzz/corpus/css/` — Minimal valid and malformed CSS3 seed stylesheets.
- `fuzz/corpus/font/` — Minimal SFNT table directory binary seed.
- `fuzz/corpus/display/` — Minimal serialized `LDIS` display list binary seed.
- `fuzz/corpus/ipc/` — Minimal serialized `LIPC` frames for `HostToContent` and `ContentToHost`.

## Running the Deterministic Suite

Run the deterministic smoke suite using the standard workspace test runner:

```sh
cargo test -p lumen-engine --test fuzz_smoke
```
