// JavaScript built-ins that are simplest to state in JavaScript itself.
(function (global) {
  "use strict";
  var define = function (target, members) {
    Reflect.ownKeys(members).forEach(function (name) {
      if (target[name] !== undefined) return;
      var held = Object.getOwnPropertyDescriptor(members, name);
      held.enumerable = false;
      held.configurable = true;
      if ("value" in held) held.writable = true;
      Object.defineProperty(target, name, held);
    });
  };
  var replace = function (target, members) {
    Object.keys(members).forEach(function (name) {
      Object.defineProperty(target, name, {
        value: members[name], writable: true, enumerable: false, configurable: true
      });
    });
  };
  var isObject = function (value) {
    return (typeof value === "object" && value !== null) || typeof value === "function";
  };

  // `Reflect` is an ordinary object that libraries add their own functions to.
  var reflect = {};
  ["apply", "construct", "defineProperty", "deleteProperty", "get", "getOwnPropertyDescriptor",
    "getPrototypeOf", "has", "isExtensible", "ownKeys", "preventExtensions", "set",
    "setPrototypeOf"].forEach(function (name) {
    Object.defineProperty(reflect, name, {
      value: Reflect[name], writable: true, enumerable: false, configurable: true
    });
  });
  Object.defineProperty(reflect, Symbol.toStringTag, { value: "Reflect", configurable: true });
  global.Reflect = reflect;

  var bitCount = function (bits) {
    bits = Math.trunc(Number(bits)) || 0;
    if (bits < 0 || bits > Number.MAX_SAFE_INTEGER) throw new RangeError("Invalid value: not (convertible to) a safe integer");
    return BigInt(bits);
  };
  var asUintN = function (bits, value) {
    if (typeof value !== "bigint") throw new TypeError("Cannot convert " + String(value) + " to a BigInt");
    // Only a negative value needs all the bits; the others may be short already.
    bits = bitCount(bits);
    if (value >= 0n && value >> bits === 0n) return value;
    var rest = value % (1n << bits);
    return rest < 0n ? rest + (1n << bits) : rest;
  };
  define(BigInt, {
    asUintN(bits, value) { return asUintN(bits, value); },
    asIntN(bits, value) {
      var rest = asUintN(bits, value);
      bits = bitCount(bits);
      return bits > 0n && rest >> (bits - 1n) === 1n ? rest - (1n << bits) : rest;
    }
  });

  define(String, {
    raw(strings, ...values) {
      var raw = strings.raw, text = "";
      for (var i = 0; i < raw.length; i++) {
        text += raw[i];
        if (i + 1 < raw.length && i < values.length) text += String(values[i]);
      }
      return text;
    }
  });
  Number.parseInt = parseInt;
  Number.parseFloat = parseFloat;

  var group = function (items, key, add) {
    var index = 0;
    for (var item of items) add(key(item, index++), item);
  };
  define(Object, {
    groupBy(items, key) {
      var out = Object.create(null);
      group(items, key, function (name, item) {
        if (out[name] === undefined) out[name] = [];
        out[name].push(item);
      });
      return out;
    }
  });
  define(Map, {
    groupBy(items, key) {
      var out = new Map();
      group(items, key, function (name, item) {
        if (!out.has(name)) out.set(name, []);
        out.get(name).push(item);
      });
      return out;
    }
  });
  var keysOf = function (other) { return other instanceof Set ? other : { [Symbol.iterator]: function () { return other.keys(); } }; };
  define(Set.prototype, {
    union(other) { var out = new Set(this); for (var v of keysOf(other)) out.add(v); return out; },
    intersection(other) { var out = new Set(); this.forEach(function (v) { if (other.has(v)) out.add(v); }); return out; },
    difference(other) { var out = new Set(); this.forEach(function (v) { if (!other.has(v)) out.add(v); }); return out; },
    symmetricDifference(other) {
      var out = this.difference(other);
      for (var v of keysOf(other)) if (!this.has(v)) out.add(v);
      return out;
    },
    isSubsetOf(other) { for (var v of this) if (!other.has(v)) return false; return true; },
    isSupersetOf(other) { for (var v of keysOf(other)) if (!this.has(v)) return false; return true; },
    isDisjointFrom(other) { for (var v of this) if (other.has(v)) return false; return true; }
  });
  define(Map.prototype, {
    getOrInsert(key, value) { if (!this.has(key)) this.set(key, value); return this.get(key); },
    getOrInsertComputed(key, make) { if (!this.has(key)) this.set(key, make(key)); return this.get(key); }
  });

  // References are strong: the target lives as long as the WeakRef does.
  global.WeakRef = class WeakRef {
    constructor(target) {
      if (!isObject(target)) throw new TypeError("WeakRef: target must be an object");
      this.__lib_target = target;
    }
    deref() { return this.__lib_target; }
  };
  global.FinalizationRegistry = class FinalizationRegistry {
    constructor(cleanup) {
      if (typeof cleanup !== "function") throw new TypeError("FinalizationRegistry: cleanup must be callable");
    }
    register() {}
    unregister() { return false; }
  };
  define(Proxy, {
    revocable(target, handler) {
      var live = Object.assign({}, handler);
      return {
        proxy: new Proxy(target, live),
        revoke: function () {
          ["get", "set", "has", "deleteProperty", "ownKeys", "apply", "construct", "getOwnPropertyDescriptor", "defineProperty", "getPrototypeOf"].forEach(function (trap) {
            live[trap] = function () { throw new TypeError("Cannot perform '" + trap + "' on a proxy that has been revoked"); };
          });
        }
      };
    }
  });
  // What classes that extend `Array` and `Promise` inherit: these make instances of the class.
  Array.__lib_statics = {
    from(items, map, self) {
      var made = new this();
      (map ? Array.from(items, map, self) : Array.from(items)).forEach(function (item) { made.push(item); });
      return made;
    },
    of() { return this.from(arguments); }
  };
  var settled = function (name) {
    return function (list) {
      return new this(function (resolve, reject) { Promise[name](list).then(resolve, reject); });
    };
  };
  Promise.__lib_statics = {
    resolve(value) { return value instanceof this ? value : new this(function (resolve) { resolve(value); }); },
    reject(reason) { return new this(function (_, reject) { reject(reason); }); },
    all: settled("all"),
    allSettled: settled("allSettled"),
    any: settled("any"),
    race: settled("race")
  };
  define(Promise, {
    withResolvers() {
      var out = {};
      out.promise = new this(function (resolve, reject) { out.resolve = resolve; out.reject = reject; });
      return out;
    },
    try(callback, ...args) { return new this(function (resolve) { resolve(callback(...args)); }); }
  });
  define(Array, {
    async fromAsync(items, map) {
      var out = [], index = 0;
      for await (var item of items) out.push(map ? await map(item, index++) : item);
      return out;
    }
  });
  define(Error, { captureStackTrace(target) { if (target.stack === undefined) target.stack = ""; } });

  var helper = function (make) {
    return function (...args) { return make(this, ...args); };
  };
  var direct = function* (it) {
    if (!it || (typeof it !== "object" && typeof it !== "function")) {
      throw new TypeError("Iterator helper called on non-object");
    }
    var next = it.next;
    if (typeof next !== "function") {
      throw new TypeError("Iterator has no next() method");
    }
    while (true) {
      var step = next.call(it);
      if (!step || (typeof step !== "object" && typeof step !== "function")) {
        throw new TypeError("Iterator result is not an object");
      }
      if (step.done) return;
      yield step.value;
    }
  };
  define(Iterator.prototype, {
    map: helper(function* (it, fn) { var i = 0; for (var v of direct(it)) yield fn(v, i++); }),
    filter: helper(function* (it, fn) { var i = 0; for (var v of direct(it)) if (fn(v, i++)) yield v; }),
    take: helper(function* (it, count) { if (count <= 0) return; for (var v of direct(it)) { yield v; if (--count <= 0) return; } }),
    drop: helper(function* (it, count) { for (var v of direct(it)) if (count-- <= 0) yield v; }),
    flatMap: helper(function* (it, fn) { var i = 0; for (var v of direct(it)) yield* fn(v, i++); }),
    reduce(fn, ...rest) {
      var has = rest.length > 0, held = rest[0], i = 0;
      for (var v of direct(this)) { if (has) held = fn(held, v, i); else { held = v; has = true; } i++; }
      if (!has) throw new TypeError("Reduce of a done iterator with no initial value");
      return held;
    },
    toArray() { var out = []; for (var v of direct(this)) out.push(v); return out; },
    forEach(fn) { var i = 0; for (var v of direct(this)) fn(v, i++); },
    some(fn) { var i = 0; for (var v of direct(this)) if (fn(v, i++)) return true; return false; },
    every(fn) { var i = 0; for (var v of direct(this)) if (!fn(v, i++)) return false; return true; },
    find(fn) { var i = 0; for (var v of direct(this)) if (fn(v, i++)) return v; }
  });

  define(Iterator, {
    from(value) {
      if (value == null) throw new TypeError("Iterator.from called on null or undefined");
      var iterator;
      if (typeof value === "string" || typeof value[Symbol.iterator] === "function") {
        iterator = value[Symbol.iterator]();
      } else if (typeof value === "object" && typeof value.next === "function") {
        iterator = value;
      } else {
        throw new TypeError("Iterator.from argument is not iterable or an iterator");
      }
      if (iterator instanceof Iterator) return iterator;
      return Iterator.prototype.map.call(iterator, function (v) { return v; });
    }
  });

  define(Object.prototype, {
    __lookupGetter__(prop) {
      var cur = Object(this);
      var key = typeof prop === "symbol" ? prop : String(prop);
      while (cur !== null) {
        var desc = Object.getOwnPropertyDescriptor(cur, key);
        if (desc) return desc.get;
        cur = Object.getPrototypeOf(cur);
      }
      return undefined;
    },
    __lookupSetter__(prop) {
      var cur = Object(this);
      var key = typeof prop === "symbol" ? prop : String(prop);
      while (cur !== null) {
        var desc = Object.getOwnPropertyDescriptor(cur, key);
        if (desc) return desc.set;
        cur = Object.getPrototypeOf(cur);
      }
      return undefined;
    },
    __defineGetter__(prop, fn) {
      if (typeof fn !== "function") throw new TypeError("Getter must be a function");
      Object.defineProperty(Object(this), typeof prop === "symbol" ? prop : String(prop), {
        get: fn, enumerable: true, configurable: true
      });
    },
    __defineSetter__(prop, fn) {
      if (typeof fn !== "function") throw new TypeError("Setter must be a function");
      Object.defineProperty(Object(this), typeof prop === "symbol" ? prop : String(prop), {
        set: fn, enumerable: true, configurable: true
      });
    }
  });

  global.escape = function escape(text) {
    return String(text).replace(/[^A-Za-z0-9@*_+\-.\/]/g, function (c) {
      var code = c.charCodeAt(0), hex = code.toString(16).toUpperCase();
      return code < 256 ? "%" + hex.padStart(2, "0") : "%u" + hex.padStart(4, "0");
    });
  };
  global.unescape = function unescape(text) {
    return String(text).replace(/%u([0-9a-fA-F]{4})|%([0-9a-fA-F]{2})/g, function (all, wide, narrow) {
      return String.fromCharCode(parseInt(wide || narrow, 16));
    });
  };

  var clone = function (value, seen) {
    if (typeof value === "function" || typeof value === "symbol") {
      throw new DOMException(String(value).slice(0, 40) + " could not be cloned", "DataCloneError");
    }
    if (!isObject(value)) return value;
    if (seen.has(value)) return seen.get(value);
    var out;
    if (value instanceof Date) return new Date(value.getTime());
    if (value instanceof RegExp) return new RegExp(value.source, value.flags);
    if (value instanceof Node) throw new DOMException("a node could not be cloned", "DataCloneError");
    if (value instanceof Map) {
      seen.set(value, out = new Map());
      value.forEach(function (held, key) { out.set(clone(key, seen), clone(held, seen)); });
      return out;
    }
    if (value instanceof Set) {
      seen.set(value, out = new Set());
      value.forEach(function (held) { out.add(clone(held, seen)); });
      return out;
    }
    if (value instanceof Error) {
      seen.set(value, out = new (global[value.name] || Error)(value.message));
      out.stack = value.stack;
      return out;
    }
    if (value instanceof ArrayBuffer || ArrayBuffer.isView(value)) {
      out = nativeClone(value);
      seen.set(value, out);
      return out;
    }
    if (value instanceof Promise || value === global) throw new DOMException("a host object could not be cloned", "DataCloneError");
    if (Array.isArray(value)) {
      seen.set(value, out = new Array(value.length));
    } else {
      seen.set(value, out = {});
    }
    Object.keys(value).forEach(function (key) { out[key] = clone(value[key], seen); });
    return out;
  };
  var nativeClone = global.structuredClone;
  global.structuredClone = function structuredClone(value) { return clone(value, new Map()); };

  // ---- Typed arrays ----------------------------------------------------------------------
  var TypedArray = Object.getPrototypeOf(Uint8Array);
  replace(TypedArray, {
    from(source, map, self) { return new this(Array.from(source, map, self)); },
    of(...values) { return new this(values); }
  });
  replace(ArrayBuffer, { isView: ArrayBuffer.isView });
  // Reads of these on an instance are answered natively; polyfills look the getters up and call
  // them on values of any kind.
  var nativeField = function (proto, name, owns) {
    Object.defineProperty(proto, name, {
      configurable: true,
      get() {
        if (!owns(this)) throw new TypeError("Illegal invocation of the getter '" + name + "'");
        return this[name];
      }
    });
  };
  // Only a real buffer can have a view.
  var BufferView = DataView;
  var isBuffer = function (value) {
    try { return isObject(value) && new BufferView(value) !== null; } catch (e) { return false; }
  };
  var isView = ArrayBuffer.isView;
  "buffer byteLength byteOffset length".split(" ").forEach(function (name) {
    nativeField(TypedArray.prototype, name, function (value) { return isView(value) && !(value instanceof DataView); });
  });
  "buffer byteLength byteOffset".split(" ").forEach(function (name) {
    nativeField(DataView.prototype, name, function (value) { return isView(value) && value instanceof DataView; });
  });
  nativeField(ArrayBuffer.prototype, "byteLength", isBuffer);

  // ---- Intl ----------------------------------------------------------------------------
  var symbols = {
    USD: "$", EUR: "€", GBP: "£", JPY: "¥", CNY: "CN¥", BRL: "R$", INR: "₹", KRW: "₩", CAD: "CA$",
    AUD: "A$", MXN: "MX$", NZD: "NZ$", HKD: "HK$", ILS: "₪", VND: "₫", TWD: "NT$"
  };
  // Decimal and group separators by language; the others use the English ones.
  var separators = {
    pt: [",", "."], es: [",", "."], de: [",", "."], it: [",", "."], nl: [",", "."], id: [",", "."],
    tr: [",", "."], da: [",", "."], fr: [",", " "], ru: [",", " "], uk: [",", " "],
    pl: [",", " "], cs: [",", " "], sv: [",", " "], nb: [",", " "], fi: [",", " "]
  };
  var localeOf = function (locales) {
    var tag = Array.isArray(locales) ? locales[0] : locales;
    if (tag === undefined || tag === null) return navigator.language || "en-US";
    return canonical(String(tag));
  };
  var canonical = function (tag) {
    if (!/^[A-Za-z]{2,8}([-_][A-Za-z0-9]{1,8})*$/.test(tag)) throw new RangeError("Incorrect locale information provided: " + tag);
    return tag.split(/[-_]/).map(function (part, index) {
      if (index === 0) return part.toLowerCase();
      if (part.length === 4) return part[0].toUpperCase() + part.slice(1).toLowerCase();
      return part.length === 2 ? part.toUpperCase() : part.toLowerCase();
    }).join("-");
  };
  var languageOf = function (locale) { return locale.split("-")[0]; };
  var supported = function (locales) {
    return Intl.getCanonicalLocales(locales).filter(function (tag) { return names[languageOf(tag)] !== undefined; });
  };
  define(Intl, {
    getCanonicalLocales(locales) {
      if (locales === undefined) return [];
      var list = typeof locales === "string" ? [locales] : Array.from(locales, String);
      return [...new Set(list.map(canonical))];
    },
    supportedValuesOf(kind) {
      return kind === "currency" ? Object.keys(symbols) : kind === "timeZone" ? ["UTC"] : [];
    }
  });

  var units = {
    percent: "%", kilometer: " km", meter: " m", celsius: "°C", fahrenheit: "°F", byte: " byte",
    kilobyte: " kB", megabyte: " MB", gigabyte: " GB", second: " sec", minute: " min", hour: " hr",
    day: " day", week: " wk", month: " mth", year: " yr", mile: " mi", kilogram: " kg", liter: " L"
  };
  var NumberFormat = class NumberFormat {
    constructor(locales, options) {
      options = options || {};
      var style = options.style || "decimal";
      if (style === "currency" && !options.currency) throw new TypeError("Currency code is required with currency style.");
      var compact = options.notation === "compact";
      var low = options.minimumFractionDigits, high = options.maximumFractionDigits;
      var base = style === "currency" ? (/^(JPY|KRW|VND)$/.test(options.currency) ? 0 : 2) : 0;
      if (low === undefined) low = high === undefined ? base : Math.min(base, high);
      if (high === undefined) high = Math.max(low, style === "currency" ? base : style === "percent" || compact ? 0 : 3);
      this.__lib_options = {
        locale: localeOf(locales), numberingSystem: "latn", style: style,
        minimumIntegerDigits: options.minimumIntegerDigits || 1,
        minimumFractionDigits: low, maximumFractionDigits: high,
        useGrouping: options.useGrouping === undefined ? "auto" : options.useGrouping,
        notation: options.notation || "standard", signDisplay: options.signDisplay || "auto"
      };
      var held = this.__lib_options;
      ["currency", "currencyDisplay", "compactDisplay", "unit", "unitDisplay", "minimumSignificantDigits", "maximumSignificantDigits"].forEach(function (name) {
        if (options[name] !== undefined) held[name] = options[name];
      });
      if (held.currency) held.currency = String(held.currency).toUpperCase();
      this.__lib_explicit = options.maximumFractionDigits !== undefined || options.minimumFractionDigits !== undefined;
      this.format = this.format.bind(this);
    }
    static supportedLocalesOf(locales) { return supported(locales); }
    resolvedOptions() { return Object.assign({}, this.__lib_options); }
    formatToParts(value) {
      var o = this.__lib_options, number = typeof value === "bigint" ? value : Number(value), parts = [];
      var put = function (type, text) { parts.push({ type: type, value: text }); };
      var marks = separators[languageOf(o.locale)] || [".", ","];
      var negative = number < 0 || Object.is(number, -0), size = negative ? -number : number;
      if (negative && o.signDisplay !== "never") put("minusSign", "-");
      else if (o.signDisplay === "always" || (o.signDisplay === "exceptZero" && size > 0)) put("plusSign", "+");
      var symbol = o.currencyDisplay === "code" ? o.currency + " " : symbols[o.currency] || (o.currency + " ");
      var after = /^(de|fr|es|it|ru|pl|cs|sv|nb|fi|da|tr|uk)$/.test(languageOf(o.locale));
      if (o.style === "currency" && !after) {
        put("currency", symbol);
        if (languageOf(o.locale) === "pt") put("literal", " ");
      }
      if (number !== number) { put("nan", "NaN"); return parts; }
      if (size === Infinity) put("infinity", "∞");
      else {
        if (o.style === "percent") size = Number(size) * 100;
        var suffix = "", low = o.minimumFractionDigits, high = o.maximumFractionDigits;
        if (o.notation === "compact") {
          var steps = [[1e12, "T"], [1e9, "B"], [1e6, "M"], [1e3, "K"]];
          for (var i = 0; i < steps.length; i++) {
            if (size >= steps[i][0] * 0.9995) { size = size / steps[i][0]; suffix = steps[i][1]; break; }
          }
          if (!this.__lib_explicit) { low = 0; high = size < 100 && size % 1 ? (size < 10 ? 1 : 0) : 0; }
        }
        var digits;
        if (o.maximumSignificantDigits !== undefined || o.minimumSignificantDigits !== undefined) {
          digits = Number(size.toPrecision(Math.min(21, o.maximumSignificantDigits || 21))).toString();
        } else {
          digits = typeof size === "bigint" ? String(size) : size >= 1e21 ? String(size) : size.toFixed(high);
          if (digits.indexOf(".") >= 0) {
            var keep = digits.indexOf(".") + 1 + low;
            while (digits.length > keep && digits.endsWith("0")) digits = digits.slice(0, -1);
            if (digits.endsWith(".")) digits = digits.slice(0, -1);
          }
        }
        var halves = digits.split("."), whole = halves[0].padStart(o.minimumIntegerDigits, "0");
        var grouped = o.useGrouping !== false && o.useGrouping !== "false" && whole.length > 3 && !(o.notation === "compact" && whole.length < 5);
        if (grouped) {
          var first = whole.length % 3 || 3;
          put("integer", whole.slice(0, first));
          for (var at = first; at < whole.length; at += 3) { put("group", marks[1]); put("integer", whole.slice(at, at + 3)); }
        } else put("integer", whole);
        if (halves[1]) { put("decimal", marks[0]); put("fraction", halves[1]); }
        if (suffix) put("compact", suffix);
      }
      if (o.style === "percent") put("percentSign", "%");
      if (o.style === "unit") put("unit", units[o.unit] || " " + o.unit);
      if (o.style === "currency" && after) { put("literal", " "); put("currency", symbol); }
      return parts;
    }
    format(value) { return this.formatToParts(value).map(function (part) { return part.value; }).join(""); }
    formatRange(start, end) { return this.format(start) + "–" + this.format(end); }
  };
  replace(Intl, { NumberFormat: callable(NumberFormat) });

  // `Intl.NumberFormat()` works without `new`.
  function callable(type) {
    var made = { [type.name]: function (...args) { return new type(...args); } }[type.name];
    made.prototype = type.prototype;
    replace(type.prototype, { constructor: made });
    replace(made, { supportedLocalesOf: type.supportedLocalesOf });
    return made;
  }

  var names = {
    en: {
      months: "January February March April May June July August September October November December".split(" "),
      days: "Sunday Monday Tuesday Wednesday Thursday Friday Saturday".split(" "), cut: 3
    },
    pt: {
      months: "janeiro fevereiro março abril maio junho julho agosto setembro outubro novembro dezembro".split(" "),
      days: "domingo segunda-feira terça-feira quarta-feira quinta-feira sexta-feira sábado".split(" "), cut: 3
    },
    es: {
      months: "enero febrero marzo abril mayo junio julio agosto septiembre octubre noviembre diciembre".split(" "),
      days: "domingo lunes martes miércoles jueves viernes sábado".split(" "), cut: 3
    },
    fr: {
      months: "janvier février mars avril mai juin juillet août septembre octobre novembre décembre".split(" "),
      days: "dimanche lundi mardi mercredi jeudi vendredi samedi".split(" "), cut: 4
    },
    de: {
      months: "Januar Februar März April Mai Juni Juli August September Oktober November Dezember".split(" "),
      days: "Sonntag Montag Dienstag Mittwoch Donnerstag Freitag Samstag".split(" "), cut: 3
    }
  };
  var dateFields = ["weekday", "era", "year", "month", "day", "dayPeriod", "hour", "minute", "second", "fractionalSecondDigits", "timeZoneName"];
  var DateTimeFormat = class DateTimeFormat {
    constructor(locales, options) {
      options = options || {};
      var o = { locale: localeOf(locales), calendar: "gregory", numberingSystem: "latn", timeZone: options.timeZone || "UTC" };
      dateFields.forEach(function (name) { if (options[name] !== undefined) o[name] = options[name]; });
      var styles = { full: 0, long: 1, medium: 2, short: 3 };
      if (options.dateStyle) {
        var level = styles[options.dateStyle];
        o.dateStyle = options.dateStyle;
        o.year = level === 3 ? "2-digit" : "numeric";
        o.month = ["long", "long", "short", "numeric"][level];
        o.day = "numeric";
        if (level === 0) o.weekday = "long";
      }
      if (options.timeStyle) {
        o.timeStyle = options.timeStyle;
        o.hour = "numeric"; o.minute = "2-digit";
        if (options.timeStyle !== "short") o.second = "2-digit";
      }
      if (!dateFields.some(function (name) { return o[name] !== undefined; })) {
        o.year = o.month = o.day = "numeric";
      }
      if (o.hour !== undefined) {
        var english = /^en(-US|-CA|-AU|-IN)?$/.test(o.locale);
        o.hour12 = options.hour12 !== undefined ? !!options.hour12 : options.hourCycle ? /^h1[12]$/.test(options.hourCycle) : english;
        o.hourCycle = o.hour12 ? "h12" : "h23";
      }
      this.__lib_options = o;
      this.format = this.format.bind(this);
    }
    static supportedLocalesOf(locales) { return supported(locales); }
    resolvedOptions() { return Object.assign({}, this.__lib_options); }
    formatToParts(value) {
      var o = this.__lib_options, date = value === undefined ? new Date() : new Date(Number(value));
      if (isNaN(date.getTime())) throw new RangeError("Invalid time value");
      var language = languageOf(o.locale), words = names[language] || names.en, parts = [];
      var put = function (type, text) { parts.push({ type: type, value: String(text) }); };
      var two = function (number, style) { return style === "2-digit" ? String(number).padStart(2, "0") : String(number); };
      var year = o.year && two(o.year === "2-digit" ? date.getUTCFullYear() % 100 : date.getUTCFullYear(), o.year);
      var day = o.day && two(date.getUTCDate(), o.day);
      var textual = o.month === "long" || o.month === "short" || o.month === "narrow";
      var name = words.months[date.getUTCMonth()];
      var month = o.month && (o.month === "long" ? name : o.month === "short" ? name.slice(0, words.cut) + (language === "pt" ? "." : "") : o.month === "narrow" ? name[0].toUpperCase() : two(date.getUTCMonth() + 1, o.month));
      var weekday = o.weekday && words.days[date.getUTCDay()];
      if (weekday && o.weekday !== "long") weekday = weekday.slice(0, o.weekday === "narrow" ? 1 : 3) + (language === "pt" ? "." : "");
      var english = language === "en", american = english && o.locale !== "en-GB";
      if (weekday) { put("weekday", weekday); if (month || day || year) put("literal", ", "); }
      var order = textual ? (american ? ["month", "day", "year"] : ["day", "month", "year"]) : american ? ["month", "day", "year"] : ["day", "month", "year"];
      if (!textual && /^(zh|ja|ko|sv|lt)$/.test(language)) order = ["year", "month", "day"];
      var shown = { year: year, month: month, day: day }, first = true;
      order.forEach(function (field) {
        if (!shown[field]) return;
        if (!first) {
          var mark = textual ? (american ? (field === "year" && day ? ", " : " ") : /^(pt|es)$/.test(language) ? " de " : language === "de" && field === "month" ? ". " : " ") : language === "de" || language === "ru" ? "." : "/";
          put("literal", mark);
        }
        first = false;
        put(field, shown[field]);
      });
      if (o.hour !== undefined || o.minute !== undefined || o.second !== undefined) {
        if (parts.length) put("literal", o.dateStyle === "long" || o.dateStyle === "full" ? (english ? " at " : " ") : ", ");
        var hours = date.getUTCHours(), fields = [];
        if (o.hour !== undefined) fields.push(["hour", two(o.hour12 ? hours % 12 || 12 : hours, o.hour12 && o.hour !== "2-digit" ? "numeric" : "2-digit")]);
        if (o.minute !== undefined) fields.push(["minute", two(date.getUTCMinutes(), fields.length || o.minute === "2-digit" ? "2-digit" : o.minute)]);
        if (o.second !== undefined) fields.push(["second", two(date.getUTCSeconds(), fields.length || o.second === "2-digit" ? "2-digit" : o.second)]);
        fields.forEach(function (field, index) { if (index) put("literal", ":"); put(field[0], field[1]); });
        if (o.hour12 && o.hour !== undefined) { put("literal", " "); put("dayPeriod", hours < 12 ? "AM" : "PM"); }
      }
      if (o.timeZoneName) { put("literal", " "); put("timeZoneName", "UTC"); }
      return parts;
    }
    format(value) { return this.formatToParts(value).map(function (part) { return part.value; }).join(""); }
    formatRange(start, end) {
      var a = this.format(start), b = this.format(end);
      return a === b ? a : a + " – " + b;
    }
  };
  replace(Intl, { DateTimeFormat: callable(DateTimeFormat) });

  var fold = function (text) { return text.normalize("NFD").replace(/[̀-ͯ]/g, ""); };
  var compareText = function (a, b, numeric, sensitivity) {
    if (numeric) {
      var left = a.match(/\d+|\D+/g) || [], right = b.match(/\d+|\D+/g) || [];
      for (var i = 0; i < Math.min(left.length, right.length); i++) {
        var both = /^\d/.test(left[i]) && /^\d/.test(right[i]);
        var order = both ? Math.sign(left[i] - right[i]) : compareText(left[i], right[i], false, sensitivity);
        if (order) return order;
      }
      return Math.sign(left.length - right.length);
    }
    var x = fold(a).toLowerCase(), y = fold(b).toLowerCase();
    if (x !== y) return x < y ? -1 : 1;
    if (a === b || sensitivity === "base") return 0;
    var p = a.toLowerCase(), q = b.toLowerCase();
    if (p !== q) return p < q ? -1 : 1;
    if (sensitivity === "accent") return 0;
    // Lowercase sorts before uppercase.
    return a > b ? -1 : 1;
  };
  define(Intl, {
    Collator: callable(class Collator {
      constructor(locales, options) {
        options = options || {};
        var numeric = !!options.numeric, sensitivity = options.sensitivity || "variant", locale = localeOf(locales);
        this.compare = function (a, b) { return compareText(String(a), String(b), numeric, sensitivity); };
        this.resolvedOptions = function () {
          return { locale: locale, usage: options.usage || "sort", sensitivity: sensitivity, ignorePunctuation: false, collation: "default", numeric: numeric, caseFirst: "false" };
        };
      }
      static supportedLocalesOf(locales) { return supported(locales); }
    }),
    DisplayNames: class DisplayNames {
      constructor(locales, options) {
        if (!options || !options.type) throw new TypeError("Required option 'type' must not be undefined");
        this.__lib_options = { locale: localeOf(locales), style: options.style || "long", type: options.type, fallback: options.fallback || "code" };
      }
      static supportedLocalesOf(locales) { return supported(locales); }
      resolvedOptions() { return Object.assign({}, this.__lib_options); }
      of(code) {
        var known = {
          language: { en: "English", pt: "Portuguese", es: "Spanish", fr: "French", de: "German", it: "Italian", ja: "Japanese", zh: "Chinese", ko: "Korean", ru: "Russian", ar: "Arabic", hi: "Hindi", nl: "Dutch", pl: "Polish", tr: "Turkish", sv: "Swedish" },
          region: { US: "United States", BR: "Brazil", GB: "United Kingdom", PT: "Portugal", ES: "Spain", FR: "France", DE: "Germany", IT: "Italy", JP: "Japan", CN: "China", KR: "South Korea", RU: "Russia", IN: "India", CA: "Canada", MX: "Mexico", AU: "Australia", AR: "Argentina" },
          currency: { USD: "US Dollar", EUR: "Euro", GBP: "British Pound", JPY: "Japanese Yen", BRL: "Brazilian Real" }
        }[this.__lib_options.type] || {};
        return known[code] || (this.__lib_options.fallback === "none" ? undefined : String(code));
      }
    }
  });
  replace(String.prototype, {
    localeCompare(other, locales, options) {
      options = options || {};
      return compareText(String(this), String(other), !!options.numeric, options.sensitivity || "variant");
    }
  });
  replace(Number.prototype, {
    toLocaleString(locales, options) { return new NumberFormat(locales, options).format(this); }
  });
  var dateText = function (date, locales, options, wanted, defaults) {
    if (isNaN(date.getTime())) return "Invalid Date";
    var given = Object.assign({}, options);
    if (!given.dateStyle && !given.timeStyle && !wanted.some(function (name) { return given[name] !== undefined; })) {
      defaults.forEach(function (name) { given[name] = name === "minute" || name === "second" ? "2-digit" : "numeric"; });
    }
    return new DateTimeFormat(locales, given).format(date);
  };
  var dateOnly = ["weekday", "year", "month", "day"], timeOnly = ["hour", "minute", "second", "dayPeriod"];
  replace(Date.prototype, {
    toLocaleDateString(locales, options) { return dateText(this, locales, options, dateOnly, ["year", "month", "day"]); },
    toLocaleTimeString(locales, options) { return dateText(this, locales, options, timeOnly, ["hour", "minute", "second"]); },
    toLocaleString(locales, options) {
      return dateText(this, locales, options, dateOnly.concat(timeOnly), ["year", "month", "day", "hour", "minute", "second"]);
    }
  });
})(globalThis);
