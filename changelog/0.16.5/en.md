# 0.16.5

## New features

- Support `-webkit-line-clamp`, `-webkit-box-orient` and `display: -webkit-inline-box`, clamping the text of a clipped vertical `-webkit-box` to the given number of lines and ending the last one with an ellipsis.
- Support the inherited `-webkit-text-fill-color` when painting text, and draw text inside `background-clip: text` boxes in a color of their background instead of painting the background over the whole box.

## Improvements

- Paint every gradient layer of a background, from the bottom up, keeping at most eight layers.
- Show bitmap images whose width or height is up to twice the image side limit, within the same memory limit, drawing them from pixels reduced to fit that side limit.
- Name base64 text of an image in `IMAGE_UNSUPPORTED_FORMAT` errors.
- Decode each web font file once per page and only when text uses it, skipping unused families, weights and fallback fonts and reporting a broken font once.
- Skip inline style writes that change nothing, keeping the current layout instead of laying the page out again.
- Report the whole time of loading and settling when `lumen-cli` runs with `--settle`, and note a possible blank page when every pixel of the image has the same color.
- Include the running and repeating functions in `SCRIPT_CALL_DEPTH` errors, and the callee expression in the error of `new` on a value that is not a constructor.
- Narrow relational and sibling invalidation using attribute selectors and logical selector alternatives, keeping unrelated document regions out of incremental restyles, which now also cover shadow hosts and their shadow trees.
- Speed up compiled JavaScript method calls on plain objects and class instances, and writes to existing properties of plain objects, with cached property positions.
- Narrow incremental restyling for relational selectors by checking which elements each rule can select and whether it reaches preceding or following siblings.
- Speed up compiled JavaScript reads and writes of class instance fields, reads through object prototypes, and reads with computed string keys.
- Compile JavaScript functions that use `arguments` to bytecode, including `arguments.callee` and arrows and closures that capture the enclosing arguments.
- Compile `try`/`finally` and `try`/`catch`/`finally` to bytecode, running finalizers for every completion and preserving iterator cleanup.
- Compile object and array destructuring declarations and assignments to bytecode, including default values, nested patterns, computed keys, rest elements, and declaration lists.
- Compile JavaScript functions that create closures, labeled statements, and for...of loops to bytecode, and compile repeated functions sooner, preserving closure semantics and iterator cleanup.
- Speed up getComputedStyle by reusing bounded cached results while styles and layout are unchanged, and cache the document style and link elements to avoid scanning the whole document after unrelated changes.
- Start downloading dynamically inserted scripts and style sheets in the background as soon as the elements are inserted, with bounded prefetching, and run each element as soon as its own download is ready instead of waiting for the whole batch.
- Speed up JavaScript execution with inline caches for bytecode reads of object properties and arrays, cached lookups of variables in enclosing scopes, and cached lookups across scripts that name the same variable.
- Cache the document's first html, head and body elements, stopping the search at the first match and invalidating the cache only when a tree change can affect those elements.
- Eliminate redundant pseudo-element style cascades and layout passes during `@container` settling and script-triggered layouts: skip container-query settling when no element establishes a query container, measure container boxes directly via `measure_page` without building a throwaway display list, preserve the incremental `pseudo_styles` cache when container sizes do not change, and reuse `ScriptLayout`'s prepared stylesheets, styles, and pseudo-element cache for the final document frame.
- Short-circuit `::before`/`::after` style resolution in `lumen-css` when no matched rule declares `content` (and skip unreachable shadow-scoped sheets when gathering pseudo-element candidates), avoiding full custom-property and cascade resolution on universal rules such as `*, ::before, ::after`.
- Allow incremental document-tree restyles in `restyle_prepared_detailed` on pages that also host shadow DOM stylesheets whenever no dirty or newly connected node touches a shadow tree.
- Run live `fetch()` and async `XMLHttpRequest` requests concurrently on the bounded background worker pool (raised to 12 workers with condition-variable completion wakeups, plus 8 workers for parallel dynamically inserted scripts/stylesheets) during initial page load instead of blocking the document thread serially.
- Fuse initial subresource loading into two parallel network waves (CSS + scripts together, then fonts + images together) and raise bounded subresource concurrency to 16 workers with a 64-connection / 8-per-host HTTP keep-alive pool.
- Precompute stylesheet selector reach metadata in `PreparedSheets`, track `appendChild` separately in `DetailedDomChanges`, narrow sibling invalidation to following siblings, and cache incremental `pseudo_styles` plus a revision fast path in `ScriptLayout`, eliminating full-document restyles on `document.head`/`document.body` appends during script execution and interactive frames.
- Reuse the parsed stylesheet pool across script-triggered layout updates in `ScriptLayout` and reuse a scratch candidate buffer with a single-bucket fast path in `lumen-css` selector indexing, reducing repeated style computation overhead on large pages.
- Improve `HTMLSlotElement.prototype.assignedNodes` / `assignedElements` and `Boolean.prototype.valueOf` / `toString` receiver `TypeError` diagnostics to report the invalid receiver type or tag name.
- Omit internal VM sentinel keys (`__lumen_*`) from the `own keys` preview in missing-method `TypeError` diagnostics.

- Format missing-method `TypeError` diagnostics with an empty computed method name as `label[""]` instead of a trailing dot `label.`.
- Capture and surface all `medium`+ errors recorded during `lumen-cli render` (including `CONSOLE_ERROR`, `SCRIPT_UNHANDLED_REJECTION`, `SCRIPT_LISTENER_ERROR`, `SCRIPT_SYNTAX_ERROR`, `JSON_SYNTAX_ERROR`, and worker-thread errors) via `ScopedErrorCapture`, emit a blank-page diagnostic note when a page has `>= 100` DOM nodes and `<= 10` layout boxes, and attach sanitized `data:` media-type context to embedded image decode errors.

## Fixes

- Give `let` and `const` in the head of `for...in` and `for...of` a new binding in compiled JavaScript, so `for (let o in a)` no longer overwrites a parameter or variable `o` outside the loop, and make a `for...in` or `for...of` head without a declaration, such as `for ([a, b] of pairs)`, assign to the existing variables.
- Close an open `<svg>` or `<math>` element when an HTML tag such as `<div>`, `<p>`, `<span>` or `<table>` (or `<font>` with `color`, `face` or `size`) appears inside it, or a `</p>` or `</br>` end tag, as the HTML parsing rules for foreign content require, while keeping HTML inside `<foreignObject>`, `<desc>`, `<title>` and MathML text elements.
- Accept grid placements with a span on both sides, such as `grid-column: span 12 / span 12`, and ignore the end span.
- Style one-shot renders with the style sheets that scripts insert while the page loads.
- Make the built-in `Function.prototype[Symbol.hasInstance]` do the ordinary `instanceof` test, so copying it onto another constructor no longer recurses without end.
- Keep `<script>` elements created by `innerHTML`, `outerHTML` and `insertAdjacentHTML` in the DOM without ever running them.
- Make `Object.prototype.isPrototypeOf` find a function on the prototype chain of its argument, such as a base class for the classes that extend it.
- Copy and list the properties of function `prototype` objects in `Object.assign`, object spread, rest destructuring, `Object.entries` and `Object.values`.
- Give no `prototype` property to arrow functions, methods, async functions and bound functions.
- Parse the content of `<noscript>` as raw text when scripting is enabled, as browsers do.
- Move `assignedNodes` and `assignedElements` off `Element.prototype` onto `HTMLSlotElement.prototype` so feature checks and optional calls on non-`<slot>` elements (such as `el.assignedElements?.()`) evaluate to `undefined` instead of throwing.
- Expose native `state` and `length` accessor descriptors and methods on `History.prototype` so scripts inspecting `Object.getOwnPropertyDescriptor(History.prototype, "state")` receive the native getter.
- Preserve `this` in optional `super` method calls (`super.method?.()` and `super[key]?.()`) in `lumen-script`.
- Implement `Boolean.prototype.valueOf` and `Boolean.prototype.toString` (including boxed and `Reflect.construct` subclass receivers) and propagate `newTarget` in `Reflect.construct` when constructing custom element superclasses, fixing Babel's `_isNativeReflectConstruct` check and transpiled custom element upgrades.
- Check inherited prototype properties in `in` and `Reflect.has` for `Array`, `NodeList`, `HTMLCollection`, and binary typed-array views so `Symbol.iterator in Object(nodeList)` and similar checks return `true`.
- Fix loose equality (`==` / `!=`) in `lumen-script` so `null` and `undefined` only match each other and never compare equal to `false`, `0`, `""`, or arrays (fixing `x == null` checks such as Bootstrap 5's option type checker).
- Return the real built-in class prototype from `Object.getPrototypeOf` for all host objects (`Map`, `Set`, `WeakMap`, `WeakSet`, `Date`, `RegExp`, `URL`, `Headers`, etc., while keeping `Object.prototype` for `Math` and `JSON`) and for `Boolean` and `Symbol` primitives, fixing libraries such as `@hapi/hoek` that clone collections via `new (Object.getPrototypeOf(x).constructor)()`.
- Stop decoding PNG chunks in `lumen-image` upon reaching a valid empty `IEND` chunk instead of failing with `PNG_TRUNCATED` on trailing bytes after `IEND`.
- Remove own properties stored on `document` and singleton host objects (`history`, `performance`, `customElements`, `Math`, `JSON`) when deleted with `delete`, so scripts that temporarily wrap and delete methods such as `document.createElement` restore the inherited prototype method.
- Support WHATWG forgiving-base64 decoding (omitted trailing `=` padding when `len % 4` is 2 or 3) in `atob` and `data:` URL decoding, while bounding cleaned-buffer allocation to the configured byte limit.
- Honor `__proto__` assignment on binary typed-array and buffer views (`ScriptValue::Binary`), fixing `Uint8Array` prototype subclassing and feature checks such as Webpack's `Buffer.TYPED_ARRAY_SUPPORT`.
- Implement `toString`, `toLocaleString`, and `valueOf` on DOM element nodes in `lumen-script`, returning the standard `[object <ClassName>]` tag instead of throwing an unknown element method error.
- Support legacy DOM event initializers (`initUIEvent`, `initMouseEvent`, and `initKeyboardEvent`) on `script_event` objects alongside `initEvent` and `initCustomEvent`.
- Replace the illegal-constructor stubs for `AudioContext` and `webkitAudioContext` in `prelude/web.js` with constructible Web Audio stubs (plus `OfflineAudioContext`) supporting `destination`, `createGain`, `createOscillator`, `createBufferSource`, `decodeAudioData`, `resume`, `suspend`, and `close`.
- Consult `Window.prototype` and host class `constructor` (`window.constructor === Window`) before falling back to `EventTarget.prototype` / `Object.prototype` on `window` property lookups, fixing frameworks such as Angular/Zone.js that inspect `target.constructor.name`.
- Allow arbitrary left-hand-side assignment targets (such as `for (obj.k in src)` and `for (arr[i] of src)`) in `for..in` and `for..of` loops in the `lumen-script` parser.
- Track legacy static `RegExp` match properties (`RegExp.$1`–`$9`, `input`/`$_`, `lastMatch`/`$&`, `lastParen`/`$+`, `leftContext`/`$\``, `rightContext`/`$'`) bounded by `max_string_bytes`, defaulting to empty strings instead of `undefined`.
- Initialize standard global `window` event handler properties (`onload`, `onerror`, `onresize`, `onscroll`, `onhashchange`, `onmessage`, etc.) to `null` so bare global reads do not throw `ReferenceError`.
- Allow aliased native array methods stored on `Array.prototype` (such as Prototype.js's `Array.prototype._each = Array.prototype.forEach`) to dispatch via `Array.prototype` and resolve on property lookups instead of failing with `unknown array method`.
- Check event expandos before the built-in `detail` field on `script_event` objects so `event.detail = ...` assignments on plain events created via `document.createEvent("Event")` (used by libraries such as lazysizes) remain readable.
- Follow transitive ES module live-export links across multiple hops (bounded to 16 hops for cycle safety) in `Scope::get` and `Scope::get_slotted`, fixing `ReferenceError` on re-exported bindings in Vite/Rolldown ESM bundles.
- Deduplicate heap accounting for shared large `JsStr` (`Arc<str>`, `>= 4096` bytes) values by allocation identity in `lumen-script` (both during execution and GC marking) and release replaced unique large strings immediately so copying a shared template string across instances no longer multiplies `SCRIPT_HEAP_BYTES` while retaining strict bounds on distinct allocations.
- Preserve each parsed script function's original source slice (via a shared `Arc<str>` per script) for `Function.prototype.toString()` and `String(fn)`, fixing scripts that inspect or decode their own function source text.
- Expose array-like `length`, numeric indices (`0..length-1`), `item(index)`, and standard WebKit-prefixed compatibility aliases (`-webkit-transform`, `-webkit-box-sizing`, `-webkit-appearance`) on `getComputedStyle()` objects so `Array.prototype.slice.call(getComputedStyle(el))` returns the list of CSS property names.
- Mark `class` prototype getters, setters, and computed-name methods as non-enumerable per ES6 `ClassDefinitionEvaluation` so `for..in` and `Object.keys` skip them (preventing `super()` loops such as `jQuery.each(this, ...)` from prematurely invoking subclass getters).
- Support `attributeFilter`, `attributeOldValue`, and `MutationRecord.oldValue` in `MutationObserver`, preventing observers filtered to specific attributes (such as `attributeFilter: ["class"]`) from re-triggering infinitely on unrelated attribute mutations like `style`.
- Implement constructible `KeyframeEffect`, `AnimationEffect`, `Animation`, `DocumentTimeline`, and `document.timeline` in `prelude/dom.js` (routing `Element.prototype.animate` through them), fixing Next.js/Web Animations hydration crashes.
- Fix `Request`/`Response` `get body()` in `prelude/web.js` so merely inspecting `.body` no longer marks `bodyUsed = true` (disturbing the body only on `getReader()`/`cancel()`/stream consumption) and support `tee()` in `Response.prototype.clone()`, eliminating false `body stream already read` errors.
- Accept `Object`/`ObjectRef` document wrappers (including `DOMParser`, `DOMImplementation.createHTMLDocument`, and `iframe.contentDocument` `__lib_holder` roots) as targets in `MutationObserver.observe`.
- Expose `SpeechSynthesis` and `window.speechSynthesis` (with `getVoices()`, `speak()`, `cancel()`, `pause()`, and `resume()`) in `prelude/web.js`.
- Store and forward `Set-Cookie` headers received on HTTP `301`/`302`/`303`/`307`/`308` redirect hops inside `HttpClient::request_parsed` via a `CookieJar` enforcing full domain, path, `Secure`, `SameSite`, and `ResourceLimits` checks, fixing redirect loops on cookie-gated origins.
- Support ECMAScript direct `eval(...)` executing in the caller's lexical scope (bailing enclosing functions out of bytecode compilation) while keeping indirect `eval` in the global scope, fixing Webpack `eval`-wrapped module bundles that reference `__webpack_require__`.
- Populate non-enumerable `arguments.callee` on `arguments` objects of non-strict functions, fixing legacy class/inheritance helpers such as Parse.ly (`PARSELY.Class.extend`) and MathJax (`MathJax.Object.Subclass`).
- Implement ES6 `super.prop = value` and `super[key] = value` assignment (`AssignTarget::SuperMember` / `AssignTarget::SuperIndex` and `write_super_member`), invoking superclass setters with `this` as receiver instead of lowering to `this.prop = value` and recursing infinitely into subclass setters.
- Enforce HTML Living Standard §7.2.2 cross-origin access checks on `iframe.contentWindow`: accessing restricted properties such as `document` on a non-blank cross-origin frame now throws a `SecurityError` `DOMException` instead of returning `undefined`, preventing infinite recursion in frame-purification scripts.
- Add `Element.prototype.setAttributeNodeNS` and `getAttributeNodeNS` in `prelude/dom.js`.
- Replace `NoopObserver` stubs for `IntersectionObserver`, `ResizeObserver`, `PerformanceObserver`, and `ReportingObserver` with proper classes in `prelude/web.js` so prototype methods (`observe`, `unobserve`, `disconnect`, `takeRecords`) are readable and bindable properties.
- Support `window.toString()`/`toLocaleString()`/`valueOf()`, `String.prototype.toLocaleString()`, ES2025 `Iterator.from()`, Annex B `Object.prototype.__lookupGetter__`/`__lookupSetter__`/`__defineGetter__`/`__defineSetter__`, and `Object.prototype` method fallback on host/function-prototype objects.
- Prevent nested synchronous `dispatchEvent()` calls from executing queued dynamically inserted `<script>` elements before the inserting caller returns (`vm/promises.rs`, `vm/events.rs`), fixing scripts that initialize state immediately after `appendChild(script)` + `dispatchEvent(...)`.
- Support `new Date(existingDate)` and `ToPrimitive` coercion in the `Date` constructor (`vm/calls.rs`), and throw `TypeError` instead of silently returning `undefined` when calling unknown methods on `Number` and `Boolean` primitives (`vm/primitive_methods.rs`), fixing TCF/Osano timestamp encoders that catch `TypeError` on `value.getTime()`.
- Expose sanitized `http(s)://host/path` script URLs (stripping userinfo, query strings, and fragments) in `Error.prototype.stack` frames (`vm/errors.rs`, `vm/error_events.rs`), fixing bundlers such as Parcel (`getBundleURL()`) that resolve dynamic chunk paths from `Error().stack`.
- Treat explicit `undefined` bounds as `0`/`length` (and handle `NaN`/`Infinity` per ECMAScript) in `Array.prototype.slice` and `String.prototype.slice` (`vm/array_methods.rs`, `vm/primitive_methods.rs`), fixing `Array.prototype.slice.call(arguments, 1, undefined)` in libraries such as Splide.js.
- Expose `addListener`, `removeListener`, `addEventListener`, `removeEventListener`, and `dispatchEvent` as readable/bindable methods on `MediaQueryList` host objects (`vm/natives.rs`, `vm/members.rs`).
- Make `element.style.cssText` read and replace the whole inline style block, and remove an inline style property when it is set to `null` or `""` (also through `setProperty`) instead of writing `null`.
- Keep the DOM element as `this` when custom elements are constructed through an ES5 `HTMLElement` adapter installed more than once, and let `for...in` enumerate Web IDL operations such as `MutationObserver.prototype.observe`.
- Resolve inherited native DOM methods through `super` and class prototypes of custom element subclasses (such as `super.getAttribute()`), and implement `EventTarget` (`addEventListener`, `removeEventListener`, `dispatchEvent`) on `performance`.
- Convert dynamic `import()` specifiers with `ToString`, so `import(new URL(...))` works, and support import attributes (`with { type: "json" }` and `assert { ... }`) with JSON modules.
- Call indexed array items through normal property lookup, including inherited items, proxies, and optional calls such as `list[i]?.()`.
- Keep the raw bytes of binary `data:` URLs in `fetch()` and `XMLHttpRequest`, decoding them lossily only when read as text.
- Expose `Request.prototype.signal` and the `IntersectionObserverEntry.prototype` attributes (`intersectionRatio`, `isIntersecting`, and others) as prototype getters for feature detection.
- Preserve `sessionStorage` across page navigations in a session and skip repeated script navigations to an address that already failed to load.
