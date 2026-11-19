# Lumen Architecture Overview

Lumen is structured as a layered, memory-safe web rendering engine written in Rust (`Edition 2021`, `Apache-2.0`). Thirteen of the fourteen workspace crates enforce `#![forbid(unsafe_code)]` with `0` external dependencies in M1–M2 (`std` only); all `unsafe` code is isolated strictly to the Win32 FFI backend of `lumen-window` and audited in [`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md) (while the Linux X11 backend runs in 100% safe Rust over `UnixStream`). All allocations are bounded through `lumen-limits`, and untrusted document processing stays strictly separated from privileged host rendering and presentation.

---

## 1. End-to-End Rendering Pipeline

```text
  HTML Bytes  ──▶ [ lumen-html ]  ──▶ Arena DOM (u32 indices) ──┐
                                                                  ▼
  CSS Bytes   ──▶ [ lumen-css ]   ──▶ Cascade & Computed Style ─┐ │
                                                                ▼ ▼
  Font Bytes  ──▶ [ lumen-font ]  ──▶ Metrics & Glyph Outlines ─┼─┼─▶ [ lumen-layout ] ──▶ DisplayList
                                                                ▲ │        (ViewportScroll,
  Image Bytes ──▶ [ lumen-image ] ──▶ Decoded RGBA8 Buffers ────┘ │         hit-test, DrawImage)
                                                                  │
                                  CPU -> GPU / Host Boundary      │
                                  (typed, serializable DisplayList)▼
                                                            PaintBackend
                                                         (lumen-raster-cpu)
                                                                  │
                                           ┌──────────────────────┴──────────────────────┐
                                           ▼                                             ▼
                                  PNG / Headless Buffer                          [ lumen-window ]
                                    (lumen-cli render)                   Native Win32 / Safe X11 / HeadlessWindow
                                                                                  (lumen-cli open)
```

### Pipeline Stages

1. **HTML Ingestion (`lumen-html` -> `lumen-dom`):**
   - Validates input byte length against `ResourceLimits::max_html_bytes`.
   - Tokenizes HTML5 streams and builds a flat, arena-backed DOM tree (`lumen-dom`), including `<img>` and `<a href>` elements.
   - Strings (tag names, attribute keys/values, text payloads) are deduplicated through an arena string interner bounded by `max_string_bytes`.
2. **Styling & Cascade (`lumen-css`):**
   - Validates stylesheet byte length (`max_css_bytes`), rule counts (`max_css_rules`), selector list lengths (`max_selectors_per_rule`), and declaration counts (`max_declarations_per_rule`).
   - Evaluates selectors against `lumen-dom` nodes, resolves inheritance/cascade, and produces compact computed styles.
3. **Typography & Glyph Extraction (`lumen-font`):**
   - Parses TrueType/OpenType tables safely in pure Rust (`#![forbid(unsafe_code)]`) without pointer arithmetic or raw memory casts.
   - Enforces bounds on font size (`max_font_bytes`), glyph count (`max_font_glyphs`), contour count (`max_glyph_contours`), outline point count (`max_glyph_points`), and composite glyph recursion depth (`max_composite_glyph_depth`).
   - Provides metrics for layout and analytical glyph rasterization for CPU backends.
4. **Image Decoding (`lumen-image`):**
   - Decodes PNG streams (including fixed and dynamic Huffman DEFLATE) and baseline JPEG images in pure safe Rust (`#![forbid(unsafe_code)]`, `0` external dependencies).
   - Validates dimensions and pixel byte budgets (`max_image_width`, `max_image_height`, `max_image_bytes`) through `ResourceLimits::validate_image_dimensions` before allocating RGBA buffers, while enforcing `max_images_per_document`.
5. **Layout, Scrolling & Hit-Testing (`lumen-layout`):**
   - Computes block, inline, flexbox, and `<img>` replaced-element geometry over the styled DOM, font metrics, and decoded images.
   - Applies `ViewportScroll` offsets and supports hit-testing over interactive `<a href>` link boxes.
   - Bounds box generation (`max_layout_boxes`) and iterative layout passes (`max_layout_steps`) so pathological documents cannot trigger unbounded reflow or stack overflow.
   - Emits a flat, resolved `DisplayList` (`lumen-display`).
6. **Display List & Backend Contract (`lumen-display` -> `PaintBackend`):**
   - `DisplayList` is a self-contained, serializable sequence of drawing commands (solid rectangles, borders, rounded clips, opacity layers, positioned glyphs, and `DrawImage` bitmaps) bounded by `max_display_items` and `max_positioned_glyphs`.
   - `PaintBackend` defines the narrow abstraction implemented by renderers.
7. **Rasterization & Host Presentation (`lumen-raster-cpu`, `lumen-window`):**
   - `lumen-raster-cpu` provides a deterministic 2D RGBA8 CPU rasterizer and a pure-Rust PNG encoder.
   - Validates framebuffer width, height, and byte size (`width * height * 4`) via `ResourceLimits::validate_framebuffer_dimensions`, as well as clip (`max_clip_stack_depth`) and opacity (`max_opacity_stack_depth`) stack depths.
   - `lumen-window` presents rendered RGBA8 framebuffers to the host surface via Win32 FFI on **Windows** (audited in [`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md)), a 100% safe Rust X11 client over `UnixStream` on **Linux**, or deterministic `HeadlessWindow` in tests/CI, returning resize, scroll, and pointer events to the host loop.
8. **Orchestration & Tooling (`lumen-ipc`, `lumen-engine`, `lumen-cli`):**
   - `lumen-ipc` defines typed messages and channel transports separating content work from host execution.
   - `lumen-engine` (`#![forbid(unsafe_code)]`) orchestrates document loading, local image decoding, `ViewportScroll`, link hit-testing, and bounded navigation history (`max_history_entries`) with zero dependency on `lumen-window`.
   - `lumen-cli` exposes headless PNG rendering (`render <input.html> <output.png>`), reproducible benchmarks (`bench`), and interactive native windowing (`open <input.html>`).

---

## 2. Arena-Backed Data Model (`u32` Indices)

Instead of pointer-heavy reference-counted trees (`Rc`/`Arc` node graphs) that fragment memory and risk deep recursive drops:

- **Contiguous Storage:** DOM nodes, layout boxes, and display commands are stored in flat `Vec`-backed arenas indexed by compact `u32` handles.
- **Deterministic Destruction:** Dropping an arena frees a contiguous buffer in $O(1)$ allocator operations without recursive stack traversal.
- **Cache Locality & Serializability:** Flat `u32` indices keep node headers compact, improve CPU cache utilization during cascade and layout passes, and translate cleanly across serialization/IPC boundaries.
- **Bounded Capacity:** All indices and lengths are checked against `lumen-limits` ceilings prior to allocation.

---

## 3. Strict CPU -> GPU / Host Separation

A foundational invariant of Lumen is the **one-way CPU -> GPU / Host boundary** anchored in `lumen-display` and `lumen-ipc`:

| Layer | Allowed Knowledge | Forbidden Knowledge |
| :--- | :--- | :--- |
| **Content Core** (`lumen-dom`, `lumen-html`, `lumen-css`, `lumen-font`, `lumen-image`, `lumen-layout`) | Bytes, `u32` arena handles, `ResourceLimits`, decoded RGBA image buffers, `ViewportScroll`, `DisplayList` commands | GPU APIs, OS window handles, driver contexts, shaders, platform FFI |
| **Boundary & Safe Orchestration** (`lumen-display`, `lumen-ipc`, `lumen-engine`) | Flat `DisplayList`, `PaintBackend` trait, bounded IPC frames (`HostToContent` / `ContentToHost`), navigation history | DOM pointers, CSS ASTs, OS window handles, raw graphics/window FFI |
| **Backend / Host Presentation** (`lumen-raster-cpu`, `lumen-window`, future GPU `PaintBackend`) | Framebuffer pixels implementing `PaintBackend`, Win32/X11 presentation surfaces, `HeadlessWindow`, OS input events | HTML/CSS parsing state, image decoding, mutable DOM trees |

Why this separation matters:

- **Security & `unsafe` Containment:** Untrusted web content (`lumen-html`, `lumen-css`, `lumen-font`, `lumen-image`, `lumen-layout`) and `lumen-engine` never touch OS window handles or graphics drivers; all Win32 `unsafe` code lives exclusively in `lumen-window`.
- **Determinism & Testability:** Every layout and image-composition change can be verified by inspecting the serialized `DisplayList`, running `lumen-raster-cpu`, or driving `HeadlessWindow` in headless CI without requiring a GPU driver or display server.
- **Seamless Future GPU Evolution:** Adding a hardware-accelerated GPU `PaintBackend` requires implementing `PaintBackend` at the host/GPU boundary while leaving `lumen-html`, `lumen-css`, `lumen-image`, `lumen-layout`, `lumen-display`, and `lumen-engine` unchanged.

---

## 4. Cross-Cutting Infrastructure Crates

- **`lumen-limits`:** Central source of truth for `ResourceLimits`, `LimitKind`, `LimitViolation`, and `BudgetCounter`. Every crate accepts limits explicitly rather than hardcoding magic constants.
- **`lumen-error`:** Centralizes the four-tier error model (`Critical`, `High`, `Medium`, `Low`), `Subsystem` tags (including `Image` and `Window`), secret redaction (`sanitize_message`), panic hook installation (`install_panic_hook`), and JSONL persistence (`ErrorLogger`).
