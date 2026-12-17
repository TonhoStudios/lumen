# 0.16.2

## New features

- The changelog index highlights the latest release and versions in development, with links to both languages in descending version order.

## Improvements

- Script diagnostics distinguish missing names inside a synchronous `try` with a `catch` handler from unprotected lookups. This identifies feature checks such as GitHub's probe for `process`.
- Invalid `new URL()` arguments now identify the input or base and the calling script in the error log, even for caught exceptions.

## Fixes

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
