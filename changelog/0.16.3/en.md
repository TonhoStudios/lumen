# 0.16.3

## Improvements

- Pages with thousands of CSS custom properties use far less memory and compute their styles faster. Each element now keeps only the custom properties it changes and shares the rest with its parent, and elements that declare the same values over the same parent share one set. On The New York Times home page, peak memory fell from about 2.9 GB to under 0.9 GB and style computation from 5.5 s to about 1 s.
- Pages with many CSS declarations Lumen cannot use load faster: each distinct warning is recorded once per style computation instead of once per element, and the error log no longer asks the file system for its folder on every record. The New York Times went from about 21,800 low-severity log lines to about 700.
- A `new Proxy()` of a value that cannot have one, which validation libraries try inside `try`/`catch`, is recorded as a low-severity diagnostic instead of a medium-severity error. Error messages for proxies and for destructuring `undefined` or `null` now say where in the script they happened.

## Fixes

- `WeakMap` and `WeakSet` are their own types instead of aliases of `Map` and `Set`. `instanceof`, `Object.prototype.toString`, `WeakMap.prototype` and `WeakSet.prototype` report them correctly, they accept only objects as keys and have only their own methods. Code that bundlers generate for private class fields now works, which brings back The New York Times video components.
- Properties that scripts store on a `Map` or `Set`, including a replacement for one of its methods, are kept. The New York Times' event library no longer stops at start-up.
- Arrays can call methods they inherit, such as `array.constructor(length)` in lodash's deep clone. The New York Times home page module now loads.
- A regular expression right after an optional call, as in `text?.replace?.(/re/, "x")`, no longer fails to parse.
- `textTracks`, `audioTracks` and `videoTracks` of media elements are empty lists that scripts can iterate with `for...of` and listen to, as video players expect.
- `new Proxy()` accepts DOM elements as its target.
- A custom property set to `unset` keeps the value it inherits, as the CSS specification requires, instead of losing it.
