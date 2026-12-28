# 0.16.5

## Improvements

- Reuse the parsed stylesheet pool across script-triggered layout updates in `ScriptLayout` and reuse a scratch candidate buffer with a single-bucket fast path in `lumen-css` selector indexing, reducing repeated style computation overhead on large pages.
- Improve `HTMLSlotElement.prototype.assignedNodes` / `assignedElements` and `Boolean.prototype.valueOf` / `toString` receiver `TypeError` diagnostics to report the invalid receiver type or tag name.
- Omit internal VM sentinel keys (`__lumen_*`) from the `own keys` preview in missing-method `TypeError` diagnostics.

- Format missing-method `TypeError` diagnostics with an empty computed method name as `label[""]` instead of a trailing dot `label.`.

## Fixes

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
