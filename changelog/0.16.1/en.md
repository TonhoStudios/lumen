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
- Regular expressions whose work grows with the square of the input, such as Polymer's `/([^\s]+?)\(([\s\S]*)\)/` on a string without a match, now finish on inputs of a few thousand characters. Patterns with catastrophic backtracking still stop at the match budget, and that error now names the pattern, the input size and where the script was.
- "Method not found" errors and DOM methods called on the wrong kind of object now say where the call happened and what the receiver was (for example `null`).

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
- `document.importNode(node, deep)` returned the same node instead of a copy, so stamping a template emptied it. It now copies the node, and custom elements in copies made by `importNode` and `cloneNode` are upgraded.
- `instanceof` follows prototype chains built with `Object.create` (Closure's `goog.inherits`) and with `__proto__`. Before, `new Child() instanceof Parent` was `false` and YouTube's component renderer rejected its own components.
- Arrays keep named properties (`array.extra = 1`), `Object.assign([], …)` returns the array, and `array[Symbol.iterator]()` returns an iterator.
- Functions inherit the methods of `Object.prototype` (`Object.hasOwnProperty.call(o, key)`) and what scripts install on `Function.prototype` or `Object.prototype`.
- `matchMedia` results accept `addListener`, `removeListener`, `addEventListener` and `removeEventListener`.
- `classList` has `length`, `value`, indexed tokens, `item()`, `replace()` and `toString()`, so scripts can iterate it.
- `document.createComment` creates a comment node with its text (it used to create an empty text node). Text and comment nodes expose `data`, `nodeValue` and `length`, and these can be changed; `nodeValue` is `null` on elements.
- Assigning `__proto__` on a prototype object or a plain object changes its prototype chain, and reading `__proto__` gives the prototype. ShadyDOM uses this to make its shadow roots inherit from `DocumentFragment.prototype`.
- `Object.getOwnPropertyDescriptor` describes built-in DOM methods such as `Element.prototype.setAttribute`. ShadyDOM copies the native methods this way before patching them.
- `history.pushState`, `replaceState`, `back`, `forward` and `go` can be read as functions, saved and bound.
- An exception thrown by a custom element's constructor, `connectedCallback`, `disconnectedCallback` or `attributeChangedCallback` is written to the error log (`SCRIPT_REACTION_ERROR`) and no longer stops the script that inserted the element or changed its attribute. An element whose constructor failed gets no further callbacks.
- Documents, fragments, shadow roots and text nodes no longer have element methods such as `getAttribute`. Polyfills check for these methods to tell elements apart, and ShadyDOM treated its shadow roots as elements.
- `Node.ELEMENT_NODE`, `Node.TEXT_NODE`, `Node.DOCUMENT_FRAGMENT_NODE` and the other node type and document position constants exist on `Node` and on every node. Before, they were `undefined`, so checks such as `node.nodeType === Node.ELEMENT_NODE` were always false.
- `Element.prototype.hasOwnProperty("matches")` and similar checks see the built-in DOM methods. Before, polyfills thought `matches` was missing and replaced it with `undefined`.
- `element.constructor` is the element's interface or custom element class, and built-in constructors have a `name` (`HTMLElement.name` is `"HTMLElement"`).
- `TreeWalker` objects follow the live tree: `currentNode` can be set to any node, and `parentNode()`, `firstChild()`, `lastChild()`, `previousSibling()`, `nextSibling()`, `previousNode()` and `nextNode()` move from there. ShadyDOM reads the real children of nodes this way, so its shadow roots now keep their content. Filter callbacks are not called; using one is written to the error log.
- Connections no longer time out on networks where IPv6 is not routed. Before, the first (IPv6) address of a host used the whole connection deadline and the IPv4 address was never tried. Each address now gets a share of the time, IPv4 and IPv6 addresses alternate, and after an IPv6 timeout IPv4 is tried first.
- Events have `composedPath()` (the target, its ancestors, `document` and `window`) and `stopImmediatePropagation()`, and keep properties scripts store on them. ShadyDOM records an event's target and path on the event itself; before, these were lost and Polymer's `iron-resizable` behavior stopped YouTube's masthead from starting.
- `<template>` elements created by `innerHTML` keep their children in their own `content` fragment, and `innerHTML` writes a template's content. Before, a nested template was its own `content`, so Polymer moved the whole template out of its `<dom-if>` while parsing and YouTube's watch page (`ytd-watch-flexy`) failed to start.
- The contents of templates have their own inert `ownerDocument`, as in browsers: elements it creates are not upgraded to custom elements until a document imports them. Before, Polymer's `<dom-if>` wrappers inside template contents ran as live elements.
- The call depth limit error says which function was running when the limit was reached.
- Scripts can nest calls about as deeply as in browsers: the browsing call depth limit rises from 64 to 10,000, and page scripts (loading, timers, events and `eval_script`) run on a thread with a large stack. Before, YouTube's component renderer stopped at the limit while building the watch page.
- Deep or runaway recursion can no longer crash the process. Each script call measures the native stack it uses and stops with a `SCRIPT_CALL_DEPTH` error before the thread's stack runs out, also in timers and events run on the caller's thread.
- `hasOwnProperty` sees static accessors that scripts define on functions with `Object.defineProperty` or `Object.defineProperties`. Polymer reads a class's `properties` this way; before, it found none, so element properties had no default values and YouTube's watch page stopped with a `SET_IS_RESPONSIVE_SECONDARY_GRID_ACTIVE` error.
- `MutationObserver` no longer stops pages that change many nodes at once: the browsing profile queues up to 65,536 records (before, 256), so YouTube's watch page no longer fails with `MUTATION_RECORDS` errors while it renders.
- Delivered `MutationRecord`s give their script heap back. Before, every record and every array passed to an observer callback stayed charged to the heap for the rest of the page.
- `MUTATION_RECORDS` and `SCRIPT_HEAP_BYTES` errors say which script was running when the limit was reached.
- Scripts have a garbage collector. Between tasks it frees the objects, functions, class instances, maps, sets and iterators scripts can no longer reach, and measures the script heap again from what is left. Before, nothing was ever freed, and arrays never gave back their heap charge, so YouTube's watch page filled its 128 MiB script heap within seconds and stopped with `SCRIPT_HEAP_BYTES` errors.
- Pages are no longer cut short at 10,000 DOM nodes. The browsing profile allows 100,000 nodes in use, and the garbage collector frees nodes nothing reaches any more, so removed and temporary nodes stop counting. Before, every node ever created counted, and YouTube's watch page stopped growing at 10,000 nodes with `DOM_NODES` errors.
- Garbage collection also runs between the timer callbacks of one tick, so one busy tick no longer fills the script heap with garbage of earlier callbacks.
