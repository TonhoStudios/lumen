# 0.16.1

## New features

- Scripts can use `document.createTreeWalker`, `document.createNodeIterator`, `document.implementation`, `document.head`, `document.dispatchEvent`, and standard document metadata properties (`readyState`, `visibilityState`, `defaultView`, `location`, `nodeType`, `nodeName`).
- Elements expose `cloneNode`, `querySelector`/`querySelectorAll`, `getElementsByTagName`/`getElementsByClassName`, `matches`, `closest`, `replaceChild`, `getRootNode`, `attachShadow`, `dispatchEvent`, `template.content`, `ownerDocument`, and sibling/child traversal properties.
- Added global JavaScript built-ins: `Number` (`MAX_SAFE_INTEGER`, `MIN_SAFE_INTEGER`, `isFinite`, `isNaN`, `isInteger`, `isSafeInteger`, `parseInt`, `parseFloat`), `encodeURI`/`decodeURI`, `encodeURIComponent`/`decodeURIComponent`, `atob`/`btoa`, `String.fromCharCode`/`fromCodePoint`, `Math.random` and extended `Math` methods, `MessageChannel`, `DOMParser`, `DataView`, and standard DOM event constructors (`MouseEvent`, `KeyboardEvent`, `PointerEvent`, etc.).
- Added ES6 `[Symbol.iterator]` iteration support for `Set`, `Map`, `Array`, `String`, and iterator objects, plus TypedArray `set`/`subarray` and extended `String.prototype` methods (`codePointAt`, `padStart`, `padEnd`, `trimStart`/`trimEnd`, `at`, `concat`, `localeCompare`, `normalize`).
- Added a `ResourceLimits::browsing()` preset with larger budgets for real-world pages. It is now the default for `RenderOptions` and for the CLI.

## Improvements

- `lumen-cli render` prints each warning instead of only their count.
- JavaScript warnings identify the failing document script and include more detail when a method or function call fails.

## Fixes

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
