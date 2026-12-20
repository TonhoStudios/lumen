# 0.16.2

## New features

- `color-scheme` selects the light or dark scheme for an element and its descendants. `light-dark()` and system colors such as `Canvas` and `LinkText` follow it, and `@supports` now checks whether a color value is valid.
- CSS colors can use `hsl()`, `hwb()`, `lab()`, `lch()`, `oklab()`, `oklch()`, `color()` with predefined spaces such as `display-p3`, and `color-mix()`. Wide-gamut colors are mapped into sRGB without shifting their hue, and declarations with these colors are no longer dropped. MDN's borders, panels and code backgrounds now appear.
- Rectangular CSS clipping now affects both painting and pointer input. Lumen supports `clip: rect(...)` on absolute and fixed elements, plus `clip-path: inset(...)` and its prefixed alias.
- Lists can use images through `list-style-image` or `list-style: url(...)`. Inside and outside markers use the decoded image dimensions and fall back to the selected marker type when the image is unavailable.
- Lists now show bullets, decimal numbers, letters and Roman numerals. The renderer supports `display: list-item`, inside and outside markers, `list-style: none` and the HTML attributes `type`, `start`, `reversed` and `value`.
- CSS outlines now support `solid`, `auto` and `none`, custom colors and widths, and positive or negative `outline-offset` values. Links and controls keep the native focus ring when the page restores it with `outline: revert`.
- CSS `vertical-align` now positions inline text, images, controls and inline blocks using alignment keywords, lengths, percentages and `calc()`. Scripts can read the result through `getComputedStyle().verticalAlign`.
- Added inherited CSS `word-break` support for `normal`, `break-all`, `keep-all` and `break-word`, including flex sizing and `getComputedStyle().wordBreak`.

- CSS `text-overflow: ellipsis` can mark the end of overflowing text in blocks with `overflow: hidden` or `clip`. The full text stays in the DOM. Fonts without an ellipsis glyph use three periods.
- CSS `text-indent` accepts positive and negative lengths, percentages and `calc()`. Use `hanging` to indent continuation lines, `each-line` to restart the indent after forced breaks, or combine both to indent only automatic wraps. Scripts can read the computed value through `getComputedStyle()`.
- Inline text supports `letter-spacing` and `word-spacing` with CSS lengths and `normal`. Line breaks, underlines and shadows follow the adjusted character positions.
- CSS `overflow-wrap` and its alias `word-wrap` let long links and words wrap inside narrow columns. Both `anywhere` and `break-word` preserve ordinary word breaks. Only `anywhere` lowers the minimum content width.
- CSS `pointer-events: none` lets clicks reach links and controls behind visible overlays. Descendants can opt back in with `auto`. Scripts can read the setting through `getComputedStyle()`.
- CSS `isolation: isolate` creates a new stacking context, and `position: sticky` elements now also establish stacking contexts even without an explicit `z-index`.
- Pages can set line thickness with `text-decoration-thickness` or the `text-decoration` shorthand and move underlines with `text-underline-offset`. A font size change inside a link keeps the original underline aligned.
- CSS can underline, overline and strike through text with solid lines and custom colors. Links, `<u>`, `<ins>`, `<s>`, `<strike>` and `<del>` now have default decorations that page styles can override.
- CSS backgrounds can display an image from a URL. The Wikipedia portal now shows its wordmark and project icons, and IANA displays its logo.
- Solid backgrounds support a single CSS alpha mask from an external or embedded image. Wikipedia's menu, search and options icons now show their shapes.
- The changelog index highlights the latest release and versions in development, with links to both languages in descending version order.

## Improvements

- The built-in font now draws 20 navigation and list symbols, including directional triangles, arrows, hollow bullets and a check mark. Basic variation selectors no longer add a missing-character box or extra space. Missing glyphs after font fallback produce one summary per affected frame.
- Form controls now respect CSS letter and word spacing. Submit buttons and dropdowns size their labels accordingly, and text areas use the same spacing for wrapping, selection and caret placement.
- Repeated URL fallbacks when scripts read `href` or `src` now produce one low-severity diagnostic per attribute and reason in each script context.
- Script logs identify calls on `null` or `undefined` and missing typed array methods inside a synchronous `try` with a `catch` handler.
- Pages can load images, CSS backgrounds and masks added by scripts or activated by a viewport change. The search branding now appears on IANA's home page.
- Background images and alpha masks now respect size, position and repetition on each axis. Repeated images stay aligned while scrolling, and only visible pixels are allocated.
- Missing CSS images now report the source type, box dimensions and coordinates without exposing the URL or image data.
- The image loader decodes embedded `data:` images in memory and reports malformed or oversized payloads without logging their contents.
- Script diagnostics distinguish missing names inside a synchronous `try` with a `catch` handler from unprotected lookups. This identifies feature checks such as GitHub's probe for `process`.
- Invalid `new URL()` arguments now identify the input or base and the calling script in the error log, even for caught exceptions.
- `ScriptContext` now supports opt-in adaptive `SCRIPT_STEPS` execution budgets (disabled by default) with verifiable progress checks, shared per-document and per-execution caps, resource pressure gates, low-severity extension diagnostics (`SCRIPT_STEP_BUDGET_EXTENDED`), and stop reason codes on `SCRIPT_STEPS` errors.
- `TileCompositor` now supports explicit bounded damage rectangles (`mark_dirty_rect` / `mark_all_dirty`) driven by hover, focus, form edits, transitions, and animations in `NavigatorSession`, and no longer hashes global item indices so inserting an item in one tile keeps unaffected tiles cached.

## Fixes

- Outer box shadows are no longer painted under the element itself, so a transparent element shows only the part outside its border. MDN's table of contents shows its side line instead of gray blocks.
- Each border side keeps its own color. `border-bottom: none` no longer turns the other sides black, `border-left-color` affects only the left side and `border-color` accepts up to four colors. This removes the black frames around MDN's tabs and UOL's menu.
- Fixed disappearing labels on positioned inline links. Backgrounds and borders now paint behind the text on each line, and opacity applies once to the whole group.
- A trailing float can share a line with preceding inline content when both fit. Shrink-to-fit containers reserve space for both, preventing overlapping header links and search bars.
- Preformatted text now treats a standalone carriage return as a line break and keeps a CRLF pair together as one break.
- Text areas keep common combining accents and joined emoji together when wrapping long words in narrow fields.
- With `white-space: pre-wrap`, consecutive spaces between words now occupy their full measured width when painted.
- Hidden boxes no longer intercept pointer input or appear in `elementFromPoint()` and `elementsFromPoint()` results.
- Positioned boxes and stacking contexts with effective `z-index: 0` now paint and hit-test above later normal-flow siblings while still letting higher `z-index` descendants escape non-stacking positioned parents.
- JavaScript `reduce` and `reduceRight` now observe changes to upcoming elements and work when borrowed by typed arrays and array-like objects. Invalid callbacks and empty reductions without an initial value throw `TypeError`.
- SVG dimensions support fractional values and units such as points. The FreeBSD footer illustration now fits the image limits even though its drawing coordinates span thousands of units.
- HTTP 204 responses to image requests no longer trigger a format error.
- Scripts that check for element methods on text or comment nodes no longer trigger false warnings about unsupported DOM features.
- Blurred shadows on tall pages remain visible when the full shadow exceeds the image size limit. Lumen allocates pixels for the visible region and keeps the blur aligned during scrolling.
- Screen rendering respects the `media` attribute on linked and inline stylesheets. GNU's print rules no longer hide the navigation or add text beside links.
- Paragraphs wrap around floated sidebars and regain their full line width below them. This prevents text from overlapping the links on SQLite's home page.
- Legacy EOT and SVG font sources no longer produce a warning when a matching font loads successfully, as on Python.org.
- Empty pages and pages without scripts can finish loading without overflowing the Windows main thread stack. The built-in JavaScript library loads on first use.
- Properties added to a JavaScript primitive wrapper stay visible through other references to the same object. This lets the selector code on Python.org finish processing its tokens.
- `URL.canParse()` returns false for invalid addresses without creating URL objects or logging a constructor failure. URL size limits still apply.
- A table directly inside `<center>` stays centered without centering ordinary cell text, fixing the headline alignment on Hacker News.
- Valid SVG images no longer generate unsupported bitmap warnings. Rejected SVGs report a missing element or the actual size limit.
- Restoring the Rust SDK manifest now removes the reserved file that prevented Cargo from publishing the crate.
- Generated CSS content decodes Unicode escapes and adjacent strings. The PostgreSQL download icon now appears in place of its escape sequence.
- Cyclic CSS variables now allow dependent declarations to use their fallbacks. A separate diagnostic distinguishes cycles from excessive nesting on pages such as Wikipedia.
- Percentage dimensions on HTML images now follow the containing block, keeping the Lua logo clear of the navigation links.
- Network HTML documents now respect byte order marks, HTTP charset declarations and early HTML encoding declarations. Accented text on Latin-1 pages displays correctly, and truncated UTF-16 ends with a replacement character.
