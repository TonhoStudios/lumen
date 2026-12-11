# 0.16.1

## Improvements

- JavaScript warnings identify the failing document script and include more detail when a method or function call fails.

## Fixes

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
