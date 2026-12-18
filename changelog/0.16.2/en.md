# 0.16.2

## New features

- CSS backgrounds can display an image from a URL. The Wikipedia portal now shows its wordmark and project icons, and IANA displays its logo.
- Solid backgrounds support a single CSS alpha mask from an external or embedded image. Wikipedia's menu, search and options icons now show their shapes.
- The changelog index highlights the latest release and versions in development, with links to both languages in descending version order.

## Improvements

- Background images and alpha masks now respect size, position and repetition on each axis. Repeated images stay aligned while scrolling, and only visible pixels are allocated.
- Missing CSS images now report the source type, box dimensions and coordinates without exposing the URL or image data.
- The image loader decodes embedded `data:` images in memory and reports malformed or oversized payloads without logging their contents.
- Script diagnostics distinguish missing names inside a synchronous `try` with a `catch` handler from unprotected lookups. This identifies feature checks such as GitHub's probe for `process`.
- Invalid `new URL()` arguments now identify the input or base and the calling script in the error log, even for caught exceptions.

## Fixes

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
