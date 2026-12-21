# 0.16.3

## New features

- Characters that no font of the page can draw, such as Chinese, Japanese and Korean text and emoji, are now drawn with the fonts installed on the system instead of empty boxes, in `lumen-cli render` and `open` and in webviews, whose sandboxed content process gets the fonts from its host. TrueType collections (`.ttc`) now load.
- Emoji are drawn in color. Layered color fonts (`COLR`/`CPAL`, such as Segoe UI Emoji on Windows) and fonts with embedded PNG images (`CBLC`/`CBDT`, such as Noto Color Emoji on Linux) now draw their glyphs in their own colors, faded by the text color's transparency as in browsers.
- `document.createTreeWalker` and `document.createNodeIterator` call the filter a page gives them, as the DOM Standard requires: it can accept, skip or (for tree walkers) reject a whole subtree. Before, the filter was ignored and only `whatToShow` chose the nodes.
- Fonts with PostScript outlines (OpenType `.otf` fonts, sfnt version `OTTO`, including CID-keyed ones) now load and draw. Before, Lumen rejected them with `TTF_UNSUPPORTED_CFF` and drew their text in the fallback font; MDN's condensed web font, for example, now loads.
- The operating system now holds every sandboxed content process to its memory budget (`max_sandbox_memory_bytes`). On Windows the process runs in a job object that caps its memory and is killed if the host ends; on Linux the host watches its resident memory and stops it when it goes over. A page that needs more than the budget is reported with `SANDBOX_MEMORY_BYTES` and a fresh content process takes over, instead of the page taking memory from the rest of the system.
- `lumen-cli render --report-memory` prints the peak memory of the render. Automated tests now render fixed, heavy local pages and fail when their peak memory goes over a budget, so a change that makes Lumen keep memory it does not need is caught before release.

## Improvements

- Loading a font checks its glyphs one at a time instead of holding every outline at once, so large fonts load with far less memory (a CJK system font: about 120 MB less at its peak).
- Pages use far less memory. Images are decoded only when they reach the viewport, at the size they are drawn at, and give their pixels back when they leave it; the compressed bytes are kept to decode them again. JavaScript syntax trees take about a third of the memory they did, and the bodies of async functions and generators are no longer stored twice. Fonts keep only the glyph outlines pages use. On The New York Times home page, decoded images went from about 155 MB to under 1 MB, syntax trees from about 270 MB to about 60 MB and fonts from about 21 MB to about 8 MB.
- The script heap now scales with the device's memory. Lumen gives pages a sixteenth of the physical memory (between 128 MiB and 2 GiB), so script-heavy pages that keep close to 128 MiB alive no longer stop with `SCRIPT_HEAP_BYTES` on machines with memory to spare. The content process memory budget grows with it. Linux also honours container (cgroup) memory limits.
- A long script task that keeps dropping what it allocates no longer runs out of heap: when the heap nears its limit in the middle of a task, Lumen measures what scripts still reach instead of stopping the page. A task that really fills the heap still stops at the limit.
- The unused, opt-in adaptive `SCRIPT_STEPS` budget was removed; scripts stay bounded by the 30-second task time limit. `SCRIPT_STEPS` errors no longer end with a `[reason ...]` code.
- Pages with thousands of CSS custom properties use far less memory and compute their styles faster. Each element now keeps only the custom properties it changes and shares the rest with its parent, and elements that declare the same values over the same parent share one set. On The New York Times home page, peak memory fell from about 2.9 GB to under 0.9 GB and style computation from 5.5 s to about 1 s.
- Pages with many CSS declarations Lumen cannot use load faster: each distinct warning is recorded once per style computation instead of once per element, and the error log no longer asks the file system for its folder on every record. The New York Times went from about 21,800 low-severity log lines to about 700.
- `TypeError`s that a page catches itself (reading a property of `undefined` or `null`, destructuring it, setting a property on it or calling something that is not a function) are recorded as low-severity diagnostics (`SCRIPT_TYPE_IN_TRY`) instead of medium-severity errors. React 19 throws such errors on purpose while it builds component stacks, which filled GitHub's and The New York Times' logs with false errors. Uncaught, they are still medium-severity errors.
- A `new Proxy()` of a value that cannot have one, which validation libraries try inside `try`/`catch`, is recorded as a low-severity diagnostic instead of a medium-severity error. Error messages for proxies and for destructuring `undefined` or `null` now say where in the script they happened.

## Fixes

- `WeakMap` and `WeakSet` are their own types instead of aliases of `Map` and `Set`. `instanceof`, `Object.prototype.toString`, `WeakMap.prototype` and `WeakSet.prototype` report them correctly, they accept only objects as keys and have only their own methods. Code that bundlers generate for private class fields now works, which brings back The New York Times video components.
- Properties that scripts store on a `Map` or `Set`, including a replacement for one of its methods, are kept. The New York Times' event library no longer stops at start-up.
- Arrays can call methods they inherit, such as `array.constructor(length)` in lodash's deep clone. The New York Times home page module now loads.
- A regular expression right after an optional call, as in `text?.replace?.(/re/, "x")`, no longer fails to parse.
- `textTracks`, `audioTracks` and `videoTracks` of media elements are empty lists that scripts can iterate with `for...of` and listen to, as video players expect.
- `new Proxy()` accepts DOM elements as its target.
- `getComputedStyle` gives semi-transparent colors with the short alpha browsers give (`rgba(0, 0, 255, 0.5)` instead of `rgba(0, 0, 255, 0.5019608)`), so scripts that compare colors as text match.
- Strings have the legacy HTML methods of ECMAScript Annex B (`anchor`, `big`, `blink`, `bold`, `fixed`, `fontcolor`, `fontsize`, `italics`, `link`, `small`, `strike`, `sub`, `sup`). Polyfill libraries that check them, as on Microsoft's home page, no longer stop with `SCRIPT_TYPE_ERROR`.
- A custom property set to `unset` keeps the value it inherits, as the CSS specification requires, instead of losing it.
