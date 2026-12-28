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
