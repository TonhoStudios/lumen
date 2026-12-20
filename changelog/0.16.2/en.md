# 0.16.2

## New features

- `<img>` elements fire `load` once their image is decoded and `error` when its source cannot be fetched or decoded, including images whose `src` a script changes. `complete`, `naturalWidth` and `naturalHeight` report the real image. Pages that hide a placeholder in their `onLoad` handler can now show the picture.
- Developers can set `LUMEN_JS_PROFILE` to a file path to record which script functions use the most execution steps. The report lists functions with their callers, using the same script numbers and byte offsets as error messages and `LUMEN_DUMP_SCRIPTS`.
- CSS lengths can use the viewport units `vw`, `vh`, `vi`, `vb`, `vmin` and `vmax`, with their `s`, `l` and `d` variants, also inside `calc()`, `min()`, `max()` and `clamp()`. `getComputedStyle()` reports them in pixels. MDN's header, sidebar and article now keep their side margins.
- Padding accepts percentages and `calc()` that mixes lengths and percentages, resolved against the width of the containing block on all four sides. The aspect-ratio pattern `padding-top: 56.25%` now reserves space for videos and images, as in UOL's main story.
- The `::part()` selector styles elements that a shadow tree exposes with the `part` attribute. MDN's login button shows only its icon, as intended.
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

- Embedded views (`LumenWebView`, `LumenRuntime`) load real web pages. They use the browsing resource profile in the host and in the content process, each subresource travels in its own frame, and images travel encoded and are decoded inside the sandboxed content process instead of the host. BBC's home page opens in a view, where it used to fail with `IPC_FRAME_TOO_LARGE` because its 70 images were sent as 122 MB of raw pixels in a single message.
- A view sends the pixels of each image to the host once. Later frames refer to images the host already holds, so scrolling and repainting no longer copy every visible image across processes.
- A content process that keeps making progress tells the host it is still working, so a page that takes longer than `worker_timeout_ms` to start no longer fails with `WORKER_IPC_TIMEOUT`. A content process that stops advancing still times out.
- Pages in a view can fetch data, load scripts and show images after they load. The sandboxed content process asks the host for each request, and the host fetches it with the view's cookies, so applications that load code on demand finish starting: BBC's home page hydrates inside a view, with its photos and the Register and Sign In buttons. Views without network access refuse these requests.
- Display lists share image pixels instead of copying them in every frame.
- In the browsing profile, a script task now stops after 30 seconds of running time (new `SCRIPT_TIME` error), as browsers flag unresponsive pages, instead of after a fixed 20 million steps. Its step ceiling rises to 2 billion as a last bound. Large framework pages such as BBC now finish hydrating: their photos and the Register and Sign In buttons appear. `try`/`catch` cannot catch `SCRIPT_TIME`. The default and strict profiles have no time limit.
- The Lumen executables (`LumenRuntime`, `LumenContent`, `lumen-cli`) allocate memory through mimalloc, which serves the interpreter's many small allocations faster than the system heap: BBC's page hydration takes about 5% less time on top of the other script improvements. Libraries and embedders keep their own allocator.
- Scripts run faster. Copying a string or host object value no longer copies its contents: strings share their text, and host objects copy their properties only when changed. Scope bindings use a faster hash and shared names, string literals and parameter names are not copied on every use, and reading a plain variable no longer builds the `window` object. Blocks, loops and `try` statements that declare nothing no longer open a scope, function calls share the scopes they captured instead of copying them, integers convert to strings without extra copies, and the engine's internal id tables use the faster hash. Variables live in short declaration-ordered lists instead of hash tables, names read from one script share a single copy, and each identifier remembers where it was last found in its innermost scope. Function calls reuse argument lists and frames no closure kept, small frames store their first bindings in place, and `typeof`, string and host object method calls, indexed property access, instance field writes and the sloppy-mode `this` no longer copy their strings or objects. Variable, instance field and host object key lookups reject most non-matching names on their first byte instead of comparing them in full. A BBC page load makes 55% fewer allocations, and its hydration takes about 46% less time.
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

- Scripts in a view's content process get the process's large script stack. Deeply nested framework code used to stop with `SCRIPT_CALL_DEPTH` there while it ran in the command-line browser.

- `Number.prototype.toString(radix)` keeps fraction digits, so `(0.5).toString(36)` returns `"0.i"` like other engines. Ids built with `Math.random().toString(36)` are no longer empty, which gives React-generated property names their random suffix. `toString(undefined)` uses base 10.
- `position: sticky` moves a box only when scrolling would carry it past its `top`, `right`, `bottom` or `left` inset, and keeps it inside its containing block. It used to behave like `position: relative`, which pushed BBC's navigation bar over the first headlines.
- Absolutely positioned boxes and boxes with `overflow: hidden` placed above the top of the page keep the height of their content. Skip links such as Globo's no longer stretch into the page as blue bars.
- Percentages on grid items now resolve against their grid area instead of the whole grid.
- Regular expressions recognize every Unicode script in `\p{Script=...}` and `\p{Script_Extensions=...}`, with exact Unicode 18.0 data in place of approximate blocks. GitHub repository pages load instead of showing "Unable to load page".
- Absolutely positioned `::before` and `::after` boxes no longer take space in the line or block that holds them, and they are placed against their containing block. Flex containers now lay out their `::before` and `::after`. Wikipedia's bookmark button keeps its height, and its selected tabs show their underline.
- Percentage `border-radius` values now round corners based on the box size. `border-radius: 50%` draws circles, such as Wikipedia's radio buttons.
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
