# Lumen Architecture Overview

Lumen is structured as a layered, memory-safe web rendering engine written in Rust (`Edition 2021`, `Apache-2.0`). Every crate enforces `#![forbid(unsafe_code)]`, bounds all allocations through `lumen-limits`, and separates untrusted document processing from privileged host rendering.

---

## 1. End-to-End Rendering Pipeline

```text
  HTML Bytes ──▶ [ lumen-html ] ──▶ Arena DOM (u32 indices) ──┐
                                                               ▼
  CSS Bytes  ──▶ [ lumen-css ]  ──▶ Cascade & Computed Style ──┼──▶ [ lumen-layout ] ──▶ DisplayList
                                                               ▲
  Font Bytes ──▶ [ lumen-font ] ──▶ Metrics & Glyph Outlines ──┘
                                                                        │
                                    CPU -> GPU / Backend Boundary       │
                                    (typed, serializable DisplayList)   ▼
                                                                 PaintBackend
                                                               (lumen-raster-cpu)
                                                                        │
                                                                        ▼
                                                               RGBA8 Framebuffer / PNG
```

### Pipeline Stages

1. **HTML Ingestion (`lumen-html` -> `lumen-dom`):**
   - Validates input byte length against `ResourceLimits::max_html_bytes`.
   - Tokenizes HTML5 streams and builds a flat, arena-backed DOM tree (`lumen-dom`).
   - Strings (tag names, attribute keys/values, text payloads) are deduplicated through an arena string interner bounded by `max_string_bytes`.
2. **Styling & Cascade (`lumen-css`):**
   - Validates stylesheet byte length (`max_css_bytes`), rule counts (`max_css_rules`), selector list lengths (`max_selectors_per_rule`), and declaration counts (`max_declarations_per_rule`).
   - Evaluates selectors against `lumen-dom` nodes, resolves inheritance/cascade, and produces compact computed styles.
3. **Typography & Glyph Extraction (`lumen-font`):**
   - Parses TrueType/OpenType tables safely in pure Rust (`#![forbid(unsafe_code)]`) without pointer arithmetic or raw memory casts.
   - Enforces bounds on font size (`max_font_bytes`), glyph count (`max_font_glyphs`), contour count (`max_glyph_contours`), outline point count (`max_glyph_points`), and composite glyph recursion depth (`max_composite_glyph_depth`).
   - Provides metrics for layout and analytical glyph rasterization for CPU backends.
4. **Layout (`lumen-layout`):**
   - Computes block, inline, and flexbox geometry over the styled DOM and font metrics.
   - Bounds box generation (`max_layout_boxes`) and iterative layout passes (`max_layout_steps`) so pathological documents cannot trigger unbounded reflow or stack overflow.
   - Emits a flat, resolved `DisplayList` (`lumen-display`).
5. **Display List & Backend Contract (`lumen-display` -> `PaintBackend`):**
   - `DisplayList` is a self-contained, serializable sequence of drawing commands (solid rectangles, borders, rounded clips, opacity layers, positioned glyphs) bounded by `max_display_items` and `max_positioned_glyphs`.
   - `PaintBackend` defines the narrow abstraction implemented by renderers.
6. **Rasterization & Output (`lumen-raster-cpu`):**
   - Milestone 1 provides a deterministic 2D RGBA8 CPU rasterizer and a pure-Rust PNG encoder.
   - Validates framebuffer width, height, and byte size (`width * height * 4`) via `ResourceLimits::validate_framebuffer_dimensions`, as well as clip (`max_clip_stack_depth`) and opacity (`max_opacity_stack_depth`) stack depths.
7. **Orchestration & Tooling (`lumen-ipc`, `lumen-engine`, `lumen-cli`):**
   - `lumen-ipc` defines typed messages and channel transports separating content work from host execution.
   - `lumen-engine` orchestrates the pipeline for embedders.
   - `lumen-cli` exposes headless rendering (`render <input.html> <output.png>`) and reproducible benchmarks.

---

## 2. Arena-Backed Data Model (`u32` Indices)

Instead of pointer-heavy reference-counted trees (`Rc`/`Arc` node graphs) that fragment memory and risk deep recursive drops:

- **Contiguous Storage:** DOM nodes, layout boxes, and display commands are stored in flat `Vec`-backed arenas indexed by compact `u32` handles.
- **Deterministic Destruction:** Dropping an arena frees a contiguous buffer in $O(1)$ allocator operations without recursive stack traversal.
- **Cache Locality & Serializability:** Flat `u32` indices keep node headers compact, improve CPU cache utilization during cascade and layout passes, and translate cleanly across serialization/IPC boundaries.
- **Bounded Capacity:** All indices and lengths are checked against `lumen-limits` ceilings prior to allocation.

---

## 3. Strict CPU -> GPU Separation

A foundational invariant of Lumen is the **one-way CPU -> GPU boundary** anchored in `lumen-display`:

| Layer | Allowed Knowledge | Forbidden Knowledge |
| :--- | :--- | :--- |
| **Content Core** (`lumen-dom`, `lumen-html`, `lumen-css`, `lumen-layout`, `lumen-font`) | Bytes, `u32` arena handles, `ResourceLimits`, `DisplayList` commands | GPU APIs, OS window handles, driver contexts, shaders, raw textures |
| **Boundary Contract** (`lumen-display`, `lumen-ipc`) | Flat `DisplayList`, `PaintBackend` trait, bounded IPC frames | DOM pointers, CSS ASTs, font file handles |
| **Backend / Host** (`lumen-raster-cpu`, future GPU `PaintBackend` in M2) | Framebuffer pixels or GPU command buffers implementing `PaintBackend` | HTML/CSS parsing state or mutable DOM trees |

Why this separation matters:

- **Security:** Untrusted web content never obtains direct access to graphics drivers or OS windowing primitives.
- **Determinism & Testability:** Every layout change can be verified by inspecting the serialized `DisplayList` or rendering deterministically with `lumen-raster-cpu` in headless CI without requiring a GPU driver.
- **Seamless M2 Evolution:** Adding hardware-accelerated rendering in Milestone 2 requires implementing `PaintBackend` for a GPU host process while leaving `lumen-html`, `lumen-css`, `lumen-layout`, and `lumen-display` unchanged.

---

## 4. Cross-Cutting Infrastructure Crates

- **`lumen-limits`:** Central source of truth for `ResourceLimits`, `LimitKind`, `LimitViolation`, and `BudgetCounter`. Every crate accepts limits explicitly rather than hardcoding magic constants.
- **`lumen-error`:** Centralizes the four-tier error model (`Critical`, `High`, `Medium`, `Low`), secret redaction (`sanitize_message`), panic hook installation (`install_panic_hook`), and JSONL persistence (`ErrorLogger`).
