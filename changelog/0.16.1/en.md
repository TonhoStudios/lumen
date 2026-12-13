# 0.16.1

## New features

- Scripts can use `document.createTreeWalker`, `document.createNodeIterator`, `document.implementation`, `document.head`, `document.dispatchEvent`, and standard document metadata properties (`readyState`, `visibilityState`, `defaultView`, `location`, `nodeType`, `nodeName`).
- Elements expose `cloneNode`, `querySelector`/`querySelectorAll`, `getElementsByTagName`/`getElementsByClassName`, `matches`, `closest`, `replaceChild`, `getRootNode`, `attachShadow`, `dispatchEvent`, `template.content`, `ownerDocument`, and sibling/child traversal properties.
- Added global JavaScript built-ins: `Number` (`MAX_SAFE_INTEGER`, `MIN_SAFE_INTEGER`, `isFinite`, `isNaN`, `isInteger`, `isSafeInteger`, `parseInt`, `parseFloat`), `encodeURI`/`decodeURI`, `encodeURIComponent`/`decodeURIComponent`, `atob`/`btoa`, `String.fromCharCode`/`fromCodePoint`, `Math.random` and extended `Math` methods, `MessageChannel`, `DOMParser`, `DataView`, and standard DOM event constructors (`MouseEvent`, `KeyboardEvent`, `PointerEvent`, etc.).
- Added ES6 `[Symbol.iterator]` iteration support for `Set`, `Map`, `Array`, `String`, and iterator objects, plus TypedArray `set`/`subarray` and extended `String.prototype` methods (`codePointAt`, `padStart`, `padEnd`, `trimStart`/`trimEnd`, `at`, `concat`, `localeCompare`, `normalize`).
- Shadow DOM: `attachShadow` creates a real shadow root that is rendered in place of the host's children. Light children are shown through `<slot>` elements (by `slot` name, with fallback content), `<style>` inside a shadow root applies only to its tree, `:host` and `:host(...)` style the host, and styles inherit from the host into the shadow tree. Scripts get `shadowRoot` (`null` for closed roots), `ShadowRoot.host` and `mode`, `getRootNode({ composed })`, `assignedSlot`, `slot.assignedNodes()`/`assignedElements()`, and `instanceof ShadowRoot`. Page events leave a shadow tree through its host.
- Added `Intl.NumberFormat` (`format`, `resolvedOptions`; grouping, minimum integer digits, fraction digits) and `Intl.DateTimeFormat` (`format`, `resolvedOptions`), formatting in English and in UTC.
- `new Request(input, init)` creates a real request (`url`, `method`, `headers`, `credentials`, `mode` and more), and `fetch(request)` sends its URL, method, headers and body.
- Added a `ResourceLimits::browsing()` preset with larger budgets for real-world pages. It is now the default for `RenderOptions` and for the CLI.

## Improvements

- `lumen-cli render` prints each warning instead of only their count.
- JavaScript warnings identify the failing document script and include more detail when a method or function call fails.
- When a page's external script could not be loaded, the error log now notes that the script was skipped and did not run.
- The error log now notes, once per member, when a page reads a standard DOM member that Lumen does not provide (for example a method of `Element.prototype`). Pages that read such a member get `undefined` and often switch to a polyfill, and the cause used to be invisible.
- Script type errors now say where they happened: the expression that was `null` or `undefined`, and the byte offset of the running function in its script, with its two callers. "Unknown element method" errors name the element.
- JSON errors give the position and size of the input instead of only failing, and method errors on engine objects name the kind of object.
- Script errors now name the script each function comes from (`inline script #3`, `external script #40 (source …)`), and "unknown element method", "unknown array method" and JSON syntax errors say where they happened.
- Requests a page opens with `XMLHttpRequest`, which Lumen does not send, are noted in the error log with their method, origin and path.
- Large script bundles run about four times faster: arrays are no longer copied on every assignment and call.

## Fixes

- `fetch(request)` used to fetch the URL `[object Object]` instead of the request's URL. It now uses the URL the request was built with, even when the page redefines `request.url`, and `data:` URLs longer than the URL size limit are accepted up to the response body limit.
- `"open" in xhr` and other `XMLHttpRequest` members now answer `true`; YouTube used to throw its request objects away and then fail calling `abort()` on `null`.
- Nodes accept a new prototype through `node.__proto__ = …` and `Object.setPrototypeOf`, so ShadyDOM can turn a document fragment into its shadow root class.
- Nodes and `window` now inherit what scripts install on `EventTarget.prototype` (in Lumen, `Object.prototype`), such as ShadyDOM's `__shady_dispatchEvent`.
- `childNodes`, `querySelectorAll` results and `attributes` support `item(index)`, and `attributes.getNamedItem(name)` works.
- `Object.defineProperty` with `get: undefined` (or `set: undefined`) now removes that half of an existing accessor instead of leaving it unchanged, and a half left out of the descriptor keeps its current function. Pages built with Polymer's `@computed` decorator, such as YouTube, no longer run a computed getter on the class prototype and fail with a `TypeError` while registering the element.
- Fixed calls such as `object[key]()` losing their receiver and scripts recursing after replacing native static methods. `Array.from` now reads array-like objects and calls the mapper with its index and receiver.
- Nested array assignments now persist, including sparse queues. Bound constructors preserve the original prototype and arguments.
- Scripts can clone dynamic template contents and insert document fragments in order. `customElements.whenDefined` waits for the matching constructor. The browsing profile accepts larger HTML fragments. `Object.getPrototypeOf` now finds the direct parent of derived class prototypes.
- Link addresses resolve against the document URL. Scripts can use namespace-aware attribute methods for XLink and XML. Deeply nested timers now yield to the browser clock.
- Indirect calls such as `(0, fn)(value)` now run the selected function. Recursive calls keep their own `var` bindings even when the declaration is in a skipped branch. Scripts can catch malformed JSON as a `SyntaxError`.
- Audio and video elements now expose basic loading, paused state and format checks. Playback remains unsupported.
- Constructing a bound function now creates an instance of the original constructor. Large script bundles run with additional stack space during document loading. JavaScript now decodes hexadecimal and Unicode string escapes, returns numbered capture groups from `exec` and non-global `match`, exposes UTC-based Date getters, and supports repeating timers.
- Scripts can find elements in detached components before inserting them into the page. Element queries now search only the relevant subtree.
- Top-level `this` resolves to `window`, functions bind `arguments`, `var` declarations are function-scoped instead of block-scoped, and plain objects fall back to `Object.prototype.toString`/`hasOwnProperty`.
- Static methods on `Object`, `Number`, `Array`, and prototype methods on `String`, `RegExp`, `Function`, `Element`, and `Document` can be read and invoked as first-class functions; `Array.prototype` methods accept array-like objects and strings; `Array.raw` is exposed for tagged template literals.
- `Object.defineProperties` applies descriptors (including static class getters), `Object.getPrototypeOf` walks prototype chains accurately (fixing Redux `isPlainObject`), and `Object.create`/`goog.inherits` preserve live prototype chains across subclasses.
- JavaScript objects keep their properties and methods when shared between functions, fixing scripts that register methods on a shared object and call them later.
- Closures keep the bindings from their declaration scope even if the caller has variables with the same names.
- Array methods such as `push` preserve changes when the array is stored in an object property or a nested index.
- DOM elements can call methods installed on `Element.prototype` by compatibility scripts.
- Scripts can read and pass around supported `Math` methods such as `Math.abs` as function values.
- DOM nodes keep properties assigned by page scripts, and documents, fragments and text nodes can call their own prototype methods.
- Array literals can contain empty slots. Indexed reads, enumeration and callbacks distinguish these slots from explicit `undefined` values.
- Functions keep properties assigned to them when another part of a script calls the same function or reads those properties.
- DOM scripts can insert or move a child before a sibling and use the exposed native Node methods from prototype wrappers.
- Array methods can be read as functions and used with call or apply, including mutations of arrays stored in nested properties.
- JavaScript can read supported computed CSS properties through getComputedStyle. Native contains can be saved or bound as a function.
- Scripts can call the global isNaN and isFinite functions to check numeric conversion.
- Long-running scripts no longer exhaust the script memory budget by mistake. Memory is now given back when a variable, property or object field is overwritten and when a function's local variables can no longer be reached. Before, every assignment was counted forever, and large applications such as YouTube's main bundle stopped running halfway.
- `JSON.parse` and `JSON.stringify` can be stored and called as function values (for example `var stringify = window.JSON.stringify`). Before, they were `undefined` when read this way.
- Ordinary `for (init; test; update)` loops no longer write false syntax errors to the error log.
- Reading a property of `null` or `undefined` now throws a catchable `TypeError`, as in browsers. Before, it quietly gave `undefined` and the script went on with a wrong value.
- The `in` operator now sees static accessors of functions and classes (also inherited through `Object.setPrototypeOf`), members of elements, and the members every object inherits from `Object.prototype`, such as `constructor`. `{}.constructor` is now `Object`. This fixes Polymer elements losing their template and class.
- Named function expressions can call themselves by their own name (`var f = function g() { return g; }`).
- Scripts can use the `SVGElement`, `Text`, `Comment`, `CDATASection`, `ProcessingInstruction`, `ShadowRoot`, `Window`, `AbortSignal`, `HTMLTemplateElement`, `HTMLCanvasElement`, `HTMLMediaElement`, `HTMLUnknownElement`, `History`, `CSSStyleSheet` and `File` interface objects and their prototypes, and the `NodeFilter` constants.
- Elements expose `clientWidth`, `clientHeight`, `offsetWidth`, `offsetHeight`, `offsetLeft`, `offsetTop`, `scrollWidth`, `scrollHeight`, `clientTop` and `clientLeft`. On the root element the client size is the viewport. `window.screen` and `devicePixelRatio` are available.
- Properties of `window` can be used as global names, for example `innerWidth` without `window.`.
- Arrays are shared by reference: changes made through another variable or inside a function are kept, and an array is equal (`===`) to itself. `sort` uses the comparison function it is given, and assigning `length` shortens or extends an array.
- Regular expressions with the `g` or `y` flag move `lastIndex` forward, so loops over `exec` end. Lookahead (`(?=...)`, `(?!...)`) and backreferences (`\1`) work, and patterns with catastrophic backtracking stop at the match budget.
- An error thrown inside a `then` callback or a promise executor now rejects the promise instead of stopping the whole script.
