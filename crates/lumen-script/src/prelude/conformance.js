// Details of the language that feature tests of polyfills look at. A built-in that fails one of
// them is replaced by a slower copy, so each must answer as the specification says.
(function (global) {
  "use strict";
  var hidden = function (target, name, value) {
    Object.defineProperty(target, name, { value: value, writable: true, enumerable: false, configurable: true });
  };
  var isObject = function (value) {
    return (typeof value === "object" && value !== null) || typeof value === "function";
  };

  // ---- Species and tags --------------------------------------------------------------------
  [Array, ArrayBuffer, Map, Set, Promise, RegExp, Object.getPrototypeOf(Uint8Array)].forEach(function (type) {
    Object.defineProperty(type, Symbol.species, { configurable: true, get() { return this; } });
  });
  var tag = function (target, name) {
    if (target) Object.defineProperty(target, Symbol.toStringTag, { value: name, writable: false, enumerable: false, configurable: true });
  };
  [Map, Set, WeakMap, WeakSet, Promise, ArrayBuffer, DataView].forEach(function (type) { tag(type.prototype, type.name); });
  tag(Symbol.prototype, "Symbol");
  var symbolValue = Symbol("").valueOf;
  var thisSymbol = function (value) {
    if (typeof value !== "symbol" && !(value instanceof Symbol)) throw new TypeError("not a symbol");
    return symbolValue.call(value);
  };
  Object.defineProperty(Symbol.prototype, "description", {
    configurable: true, get() { return thisSymbol(this).description; }
  });
  hidden(Symbol.prototype, "toString", Symbol("").toString);
  hidden(Symbol.prototype, "valueOf", symbolValue);
  Object.defineProperty(Symbol.prototype, Symbol.toPrimitive, {
    configurable: true, value: function () { return thisSymbol(this); }
  });
  tag(Object.getPrototypeOf([].keys()), "Array Iterator");
  tag(Object.getPrototypeOf(new Map().keys()), "Map Iterator");
  tag(Object.getPrototypeOf(new Set().keys()), "Set Iterator");
  tag(Object.getPrototypeOf(""[Symbol.iterator]()), "String Iterator");
  tag(Object.getPrototypeOf("".matchAll(/a/g)), "RegExp String Iterator");
  Object.defineProperty(Object.getPrototypeOf(Uint8Array.prototype), Symbol.toStringTag, {
    configurable: true,
    get() { return ArrayBuffer.isView(this) && !(this instanceof DataView) ? this.constructor.name : undefined; }
  });
  [Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array, Int32Array, Uint32Array,
    Float32Array, Float64Array, BigInt64Array, BigUint64Array].forEach(function (type) {
    Object.defineProperty(type.prototype, "BYTES_PER_ELEMENT", { value: type.BYTES_PER_ELEMENT });
  });

  // ---- Iteration ---------------------------------------------------------------------------
  hidden(Array.prototype, Symbol.iterator, Array.prototype.values);
  var unscopables = Object.create(null);
  "at copyWithin entries fill find findIndex findLast findLastIndex flat flatMap includes keys toReversed toSorted toSpliced values".split(" ").forEach(function (name) { unscopables[name] = true; });
  Object.defineProperty(Array.prototype, Symbol.unscopables, { value: unscopables, configurable: true });
  hidden(Map.prototype, Symbol.iterator, Map.prototype.entries);
  hidden(Set.prototype, Symbol.iterator, Set.prototype.values);
  [NodeList, DOMTokenList].forEach(function (type) {
    ["forEach", "keys", "values", "entries"].forEach(function (name) {
      if (!type.prototype[name]) hidden(type.prototype, name, Array.prototype[name]);
    });
  });
  [NodeList, HTMLCollection].forEach(function (type) {
    hidden(type.prototype, Symbol.iterator, Array.prototype.values);
    hidden(type.prototype, "item", function item(index) {
      var found = this[Math.trunc(Number(index)) || 0];
      return found === undefined ? null : found;
    });
    tag(type.prototype, type.name);
  });
  hidden(HTMLCollection.prototype, "namedItem", function namedItem(name) {
    name = String(name);
    if (name !== "") {
      for (var index = 0; index < this.length; index++) {
        var element = this[index];
        if (element.id === name || element.getAttribute("name") === name) return element;
      }
    }
    return null;
  });

  hidden(Iterator.prototype, Symbol.iterator, function () { return this; });

  // ---- Strings -----------------------------------------------------------------------------
  hidden(String.prototype, "trimLeft", String.prototype.trimStart);
  hidden(String.prototype, "trimRight", String.prototype.trimEnd);

  // ---- Functions ---------------------------------------------------------------------------
  Object.defineProperty(Function.prototype, "name", { value: "", configurable: true });
  // The ordinary test, which does not ask for Symbol.hasInstance again: pages copy this
  // function onto constructors of their own.
  var request = global.__lib_host.request;
  Object.defineProperty(Function.prototype, Symbol.hasInstance, {
    value: global.__lib_host.hasInstance = function (value) { return typeof this === "function" && isObject(value) && request("hasInstance", value, this); }
  });

  // ---- Methods that work on any receiver ---------------------------------------------------
  var dateToJson = function toJSON() {
    if (this instanceof Date && isNaN(this.getTime())) return null;
    return this.toISOString();
  };
  hidden(Date.prototype, "toJSON", dateToJson);
  Object.defineProperty(Date.prototype, Symbol.toPrimitive, {
    configurable: true,
    value: function (hint) {
      if (!isObject(this)) throw new TypeError("Date.prototype[Symbol.toPrimitive] called on a primitive");
      if (hint === "number") return this.valueOf();
      if (hint === "string" || hint === "default") return this.toString();
      throw new TypeError("Invalid hint: " + String(hint));
    }
  });
  var settle = Promise.prototype.finally;
  hidden(Promise.prototype, "finally", function (callback) {
    if (this instanceof Promise) return settle.call(this, callback);
    if (!isObject(this) || typeof this.then !== "function") throw new TypeError("Promise.prototype.finally called on an object without then");
    if (typeof callback !== "function") return this.then(callback, callback);
    return this.then(
      function (value) { return Promise.resolve(callback()).then(function () { return value; }); },
      function (reason) { return Promise.resolve(callback()).then(function () { throw reason; }); }
    );
  });
  var regexpText = RegExp.prototype.toString;
  hidden(RegExp.prototype, "toString", function () {
    if (this instanceof RegExp) return regexpText.call(this);
    if (!isObject(this)) throw new TypeError("RegExp.prototype.toString called on a primitive");
    return "/" + String(this.source) + "/" + String(this.flags);
  });
  // `RegExp.prototype[Symbol.split]` on an object that is not a regular expression but works
  // like one.
  RegExp.__lib_split = function (text, limit) {
    var type = this.constructor, species = isObject(type) ? type[Symbol.species] : undefined;
    var flags = String(this.flags);
    var splitter = new (species || RegExp)(this, flags.includes("y") ? flags : flags + "y");
    var parts = [], most = limit === undefined ? 4294967295 : limit >>> 0, start = 0, at = 0;
    text = String(text);
    if (most === 0) return parts;
    if (text.length === 0) return splitter.exec(text) === null ? [text] : parts;
    while (at < text.length) {
      splitter.lastIndex = at;
      var found = splitter.exec(text), end = Math.min(Number(splitter.lastIndex) || 0, text.length);
      if (found === null || end === start) { at++; continue; }
      parts.push(text.slice(start, at));
      if (parts.length === most) return parts;
      for (var index = 1; index < found.length; index++) {
        parts.push(found[index]);
        if (parts.length === most) return parts;
      }
      start = at = end;
    }
    parts.push(text.slice(start));
    return parts;
  };
  Object.defineProperty(RegExp.prototype.toString, "name", { value: "toString", configurable: true });
  Object.defineProperty(Promise.prototype.finally, "name", { value: "finally", configurable: true });
})(globalThis);
