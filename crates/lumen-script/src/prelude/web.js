// Web platform APIs that are not tied to the document tree: events, fetch, files, streams.
(function (global) {
  "use strict";
  // What the engine calls in here, and `request`, which asks the engine for something.
  var host = global.__lib_host, NativePromise = Promise;
  var hidden = function (target, members) {
    Reflect.ownKeys(members).forEach(function (name) {
      var held = Object.getOwnPropertyDescriptor(members, name);
      held.enumerable = false;
      held.configurable = true;
      if ("value" in held) held.writable = true;
      Object.defineProperty(target, name, held);
    });
  };
  var missing = function (target, members) {
    Reflect.ownKeys(members).forEach(function (name) {
      if (target[name] === undefined) hidden(target, { [name]: members[name] });
    });
  };
  var expose = function (types) {
    Object.keys(types).forEach(function (name) { hidden(global, { [name]: types[name] }); });
  };
  var illegal = function () { throw new TypeError("Illegal constructor"); };
  var interfaces = function (names) {
    names.split(" ").forEach(function (name) {
      if (global[name] !== undefined) return;
      var type = class { constructor() { illegal(); } };
      Object.defineProperty(type, "name", { value: name });
      hidden(type.prototype, { get [Symbol.toStringTag]() { return name; } });
      hidden(global, { [name]: type });
    });
  };
  // Read-only Web IDL attributes, kept in `__lib_<name>` of each object.
  var attributes = function (type, names) {
    names.split(" ").forEach(function (name) {
      var slot = "__lib_" + name;
      Object.defineProperty(type.prototype, name, {
        configurable: true, enumerable: true,
        get() { return this[slot]; }
      });
    });
  };
  var later = function (callback) { setTimeout(callback, 0); };
  // An `on<type>` property that runs after the listeners, as a listener of its own.
  var handlers = function (type, names) {
    names.split(" ").forEach(function (name) {
      var slot = "__lib_on" + name;
      Object.defineProperty(type.prototype, "on" + name, {
        configurable: true, enumerable: true,
        get() { return this[slot] ? this[slot].handler : null; },
        set(handler) {
          var held = this[slot];
          if (typeof handler !== "function") { if (held) held.handler = null; return; }
          if (held) { held.handler = handler; return; }
          held = this[slot] = { handler: handler };
          this.addEventListener(name, function (event) {
            if (held.handler && held.handler.call(this, event) === false) event.preventDefault();
          });
        }
      });
    });
  };

  // ---- Events --------------------------------------------------------------------------
  missing(Event.prototype, {
    get isTrusted() { return false; },
    get eventPhase() { return this.currentTarget ? (this.currentTarget === this.target ? 2 : 3) : 0; },
    get timeStamp() { return performance.now(); },
    get returnValue() { return !this.defaultPrevented; },
    set returnValue(value) { if (!value) this.preventDefault(); },
    get cancelBubble() { return false; },
    set cancelBubble(value) { if (value) this.stopPropagation(); },
    get composed() { return !!this.__lib_composed; }
  });
  [Event, Event.prototype].forEach(function (holder) {
    missing(holder, { NONE: 0, CAPTURING_PHASE: 1, AT_TARGET: 2, BUBBLING_PHASE: 3 });
  });
  var copy = function (event, init, defaults) {
    init = init || {};
    Object.keys(defaults).forEach(function (name) {
      event[name] = init[name] === undefined ? defaults[name] : init[name];
    });
  };
  var eventType = function (name, Parent, defaults, extra) {
    var type = class extends Parent {
      constructor(kind, init) {
        if (arguments.length === 0) throw new TypeError("Failed to construct '" + name + "': 1 argument required, but only 0 present.");
        super(kind, init);
        copy(this, init, defaults);
      }
    };
    Object.defineProperty(type, "name", { value: name });
    hidden(type.prototype, { get [Symbol.toStringTag]() { return name; } });
    if (extra) hidden(type.prototype, extra);
    expose({ [name]: type });
    return type;
  };
  var modifiers = { ctrlKey: false, shiftKey: false, altKey: false, metaKey: false };
  var modifier = {
    getModifierState(key) { return !!this[{ Control: "ctrlKey", Shift: "shiftKey", Alt: "altKey", Meta: "metaKey" }[key]]; }
  };
  var UI = eventType("UIEvent", Event, { view: null, which: 0 });
  var Mouse = eventType("MouseEvent", UI, Object.assign({
    screenX: 0, screenY: 0, clientX: 0, clientY: 0, button: 0, buttons: 0, relatedTarget: null, movementX: 0, movementY: 0
  }, modifiers), Object.assign({
    get x() { return this.clientX; }, get y() { return this.clientY; },
    get pageX() { return this.clientX + global.scrollX; }, get pageY() { return this.clientY + global.scrollY; },
    get offsetX() { return this.clientX; }, get offsetY() { return this.clientY; },
    initMouseEvent(kind, bubbles, cancelable, view, detail, screenX, screenY, clientX, clientY, ctrlKey, altKey, shiftKey, metaKey, button, relatedTarget) {
      this.initEvent(kind, bubbles, cancelable);
      this.view = view || null;
      this.screenX = Number(screenX) || 0; this.screenY = Number(screenY) || 0;
      this.clientX = Number(clientX) || 0; this.clientY = Number(clientY) || 0;
      this.ctrlKey = !!ctrlKey; this.altKey = !!altKey; this.shiftKey = !!shiftKey; this.metaKey = !!metaKey;
      this.button = Number(button) || 0;
      this.relatedTarget = relatedTarget || null;
    }
  }, modifier));
  eventType("PointerEvent", Mouse, {
    pointerId: 0, width: 1, height: 1, pressure: 0, tiltX: 0, tiltY: 0, pointerType: "", isPrimary: false
  }, { getCoalescedEvents() { return []; }, getPredictedEvents() { return []; } });
  eventType("WheelEvent", Mouse, { deltaX: 0, deltaY: 0, deltaZ: 0, deltaMode: 0 });
  eventType("DragEvent", Mouse, { dataTransfer: null });
  eventType("KeyboardEvent", UI, Object.assign({ key: "", code: "", location: 0, repeat: false, isComposing: false, keyCode: 0, charCode: 0 }, modifiers), modifier);
  eventType("FocusEvent", UI, { relatedTarget: null });
  eventType("InputEvent", UI, { data: null, inputType: "", isComposing: false, dataTransfer: null });
  eventType("CompositionEvent", UI, { data: "" });
  eventType("TouchEvent", UI, Object.assign({ touches: [], targetTouches: [], changedTouches: [] }, modifiers));
  var Failure = eventType("ErrorEvent", Event, { message: "", filename: "", lineno: 0, colno: 0, error: undefined });
  eventType("MessageEvent", Event, { data: null, origin: "", lastEventId: "", source: null, ports: [] });
  var HashChange = eventType("HashChangeEvent", Event, { oldURL: "", newURL: "" });
  var PopState = eventType("PopStateEvent", Event, { state: null });
  eventType("TransitionEvent", Event, { propertyName: "", elapsedTime: 0, pseudoElement: "" });
  eventType("AnimationEvent", Event, { animationName: "", elapsedTime: 0, pseudoElement: "" });
  eventType("AnimationPlaybackEvent", Event, { currentTime: null, timelineTime: null });
  eventType("ProgressEvent", Event, { lengthComputable: false, loaded: 0, total: 0 });
  eventType("CloseEvent", Event, { wasClean: false, code: 0, reason: "" });
  eventType("SubmitEvent", Event, { submitter: null });
  var FormDataReady = eventType("FormDataEvent", Event, { formData: null });
  eventType("StorageEvent", Event, { key: null, oldValue: null, newValue: null, url: "", storageArea: null });
  eventType("PageTransitionEvent", Event, { persisted: false });
  var Rejection = eventType("PromiseRejectionEvent", Event, { promise: null, reason: undefined });
  eventType("ClipboardEvent", Event, { clipboardData: null });
  eventType("ToggleEvent", Event, { oldState: "", newState: "" });
  eventType("MediaQueryListEvent", Event, { media: "", matches: false });
  eventType("SecurityPolicyViolationEvent", Event, { blockedURI: "", violatedDirective: "" });
  eventType("BeforeUnloadEvent", Event, {});
  eventType("TrackEvent", Event, { track: null });
  host.MouseEvent = Mouse;
  host.ErrorEvent = Failure;
  host.errorEvent = function (message, filename, lineno, colno, error) {
    return new Failure("error", { cancelable: true, message: message, filename: filename, lineno: lineno, colno: colno, error: error });
  };
  host.rejectionEvent = function (name, promise, reason) {
    return new Rejection(name, { cancelable: name === "unhandledrejection", promise: promise, reason: reason });
  };
  host.hashChanged = function (oldURL, newURL) {
    later(function () {
      global.dispatchEvent(new PopState("popstate", { state: null }));
      global.dispatchEvent(new HashChange("hashchange", { oldURL: oldURL, newURL: newURL }));
    });
  };
  "onerror onunhandledrejection onrejectionhandled".split(" ").forEach(function (name) {
    if (global[name] === undefined) global[name] = null;
  });
  expose({
    Touch: class Touch { constructor(init) { copy(this, init, { identifier: 0, target: null, clientX: 0, clientY: 0, screenX: 0, screenY: 0, pageX: 0, pageY: 0, radiusX: 0, radiusY: 0, rotationAngle: 0, force: 0 }); } }
  });

  // ---- URLSearchParams and URL ---------------------------------------------------------
  var pairsOf = function (params) {
    var text = params.toString();
    if (!text) return [];
    var read = function (part) { return decodeURIComponent(part.replace(/\+/g, " ")); };
    return text.split("&").map(function (pair) {
      var at = pair.indexOf("=");
      return at < 0 ? [read(pair), ""] : [read(pair.slice(0, at)), read(pair.slice(at + 1))];
    });
  };
  var listed = function (pairs) {
    return {
      entries() { return pairs(this)[Symbol.iterator](); },
      keys() { return pairs(this).map(function (pair) { return pair[0]; })[Symbol.iterator](); },
      values() { return pairs(this).map(function (pair) { return pair[1]; })[Symbol.iterator](); },
      // What the callback adds or removes counts for the rest of the walk.
      forEach(callback, self) {
        for (var at = 0, list = pairs(this); at < list.length; at++, list = pairs(this)) callback.call(self, list[at][1], list[at][0], this);
      },
      [Symbol.iterator]() { return pairs(this)[Symbol.iterator](); }
    };
  };
  hidden(URLSearchParams.prototype, listed(pairsOf));
  hidden(URLSearchParams.prototype, {
    get [Symbol.toStringTag]() { return "URLSearchParams"; }
  });
  hidden(URL.prototype, {
    toJSON() { return this.href; },
    get [Symbol.toStringTag]() { return "URL"; }
  });
  var blobs = new Map();
  missing(URL, {
    parse(url, base) {
      if (!(base === undefined ? URL.canParse(url) : URL.canParse(url, base))) return null;
      return base === undefined ? new URL(url) : new URL(url, base);
    },
    createObjectURL(blob) {
      var url = "blob:" + location.origin + "/" + crypto.randomUUID();
      blobs.set(url, blob);
      return url;
    },
    revokeObjectURL(url) { blobs.delete(String(url)); }
  });

  // ---- Blob, File and FileReader -------------------------------------------------------
  var utf8 = new TextEncoder(), textOf = new TextDecoder();
  // A body is held as text or, when it is not text, as a Uint8Array.
  var isBinary = function (value) { return value instanceof ArrayBuffer || ArrayBuffer.isView(value); };
  var asText = function (held) { return typeof held === "string" ? held : textOf.decode(held); };
  var asBytes = function (held) {
    if (typeof held === "string") return utf8.encode(held);
    if (held instanceof ArrayBuffer) return new Uint8Array(held);
    return held instanceof Uint8Array ? held : new Uint8Array(held.buffer, held.byteOffset, held.byteLength);
  };
  var partOf = function (part) {
    if (part instanceof Blob) return part.__lib_data;
    return isBinary(part) ? asBytes(part) : String(part);
  };
  var joined = function (parts) {
    if (parts.every(function (part) { return typeof part === "string"; })) return parts.join("");
    parts = parts.map(asBytes);
    var out = new Uint8Array(parts.reduce(function (sum, part) { return sum + part.length; }, 0)), at = 0;
    parts.forEach(function (part) { out.set(part, at); at += part.length; });
    return out;
  };
  var Blob = class Blob {
    constructor(parts, options) {
      this.__lib_data = parts ? joined(Array.from(parts, partOf)) : "";
      this.__lib_type = options && options.type ? String(options.type).toLowerCase() : "";
    }
    get size() { return asBytes(this.__lib_data).length; }
    get type() { return this.__lib_type; }
    text() { return NativePromise.resolve(asText(this.__lib_data)); }
    bytes() { return NativePromise.resolve(asBytes(this.__lib_data).slice()); }
    arrayBuffer() { return this.bytes().then(function (bytes) { return bytes.buffer; }); }
    slice(start, end, type) {
      var part = new Blob([], { type: type || "" });
      part.__lib_data = asBytes(this.__lib_data).slice(start, end);
      return part;
    }
    stream() { return new Response(this).body; }
    get [Symbol.toStringTag]() { return "Blob"; }
  };
  var File = class File extends Blob {
    constructor(parts, name, options) {
      super(parts, options);
      this.__lib_name = String(name);
      this.__lib_modified = options && options.lastModified !== undefined ? options.lastModified : Date.now();
    }
    get name() { return this.__lib_name; }
    get lastModified() { return this.__lib_modified; }
    get webkitRelativePath() { return ""; }
    get [Symbol.toStringTag]() { return "File"; }
  };
  var binaryString = function (held) {
    var bytes = asBytes(held), out = "";
    for (var i = 0; i < bytes.length; i += 4096) out += String.fromCharCode.apply(null, bytes.subarray(i, i + 4096));
    return out;
  };
  var FileReader = class FileReader extends EventTarget {
    constructor() { super(); this.readyState = 0; this.result = null; this.error = null; }
    __lib_read(blob, make) {
      var reader = this;
      reader.readyState = 1;
      later(function () {
        reader.readyState = 2;
        reader.result = make(blob.__lib_data);
        ["load", "loadend"].forEach(function (kind) {
          reader.dispatchEvent(new ProgressEvent(kind, { loaded: blob.size, total: blob.size }));
        });
      });
    }
    readAsText(blob) { this.__lib_read(blob, asText); }
    readAsBinaryString(blob) { this.__lib_read(blob, binaryString); }
    readAsArrayBuffer(blob) { this.__lib_read(blob, function (held) { return asBytes(held).slice().buffer; }); }
    readAsDataURL(blob) {
      this.__lib_read(blob, function (held) {
        return "data:" + (blob.type || "application/octet-stream") + ";base64," + btoa(binaryString(held));
      });
    }
    abort() { this.readyState = 2; }
  };
  hidden(FileReader, { EMPTY: 0, LOADING: 1, DONE: 2 });
  handlers(FileReader, "load loadend loadstart progress error abort");
  expose({ Blob: Blob, File: File, FileReader: FileReader });

  // ---- Headers, FormData, Request, Response and fetch ----------------------------------
  var Headers = class Headers {
    constructor(init) {
      this.__lib_map = new Map();
      if (init === undefined || init === null) return;
      var self = this;
      if (init instanceof Headers) init.forEach(function (value, name) { self.append(name, value); });
      else if (typeof init[Symbol.iterator] === "function") for (var pair of init) self.append(pair[0], pair[1]);
      else Object.keys(init).forEach(function (name) { self.append(name, init[name]); });
    }
    append(name, value) {
      name = String(name).toLowerCase();
      if (!/^[!#$%&'*+\-.^_`|~0-9a-z]+$/.test(name)) throw new TypeError("Invalid header name: " + name);
      value = String(value).trim();
      this.__lib_map.set(name, this.__lib_map.has(name) ? this.__lib_map.get(name) + ", " + value : value);
    }
    set(name, value) { this.delete(name); this.append(name, value); }
    get(name) { var held = this.__lib_map.get(String(name).toLowerCase()); return held === undefined ? null : held; }
    has(name) { return this.__lib_map.has(String(name).toLowerCase()); }
    delete(name) { this.__lib_map.delete(String(name).toLowerCase()); }
    getSetCookie() { var held = this.get("set-cookie"); return held === null ? [] : [held]; }
    get [Symbol.toStringTag]() { return "Headers"; }
  };
  hidden(Headers.prototype, listed(function (headers) {
    return [...headers.__lib_map].sort(function (a, b) { return a[0] < b[0] ? -1 : 1; });
  }));
  // The entries a form is submitted with (HTML Standard, "constructing the entry list").
  var filling = new WeakSet();
  var fill = function (data, form, submitter) {
    var add = function (name, value) { data.__lib_list.push([name, value]); };
    var all = form.id ? form.getRootNode() : form;
    Array.from(all.querySelectorAll("input,button,select,textarea")).forEach(function (field) {
      if (field.form !== form || host.request("isDisabled", field) || field.closest("datalist")) return;
      var tag = field.tagName, kind = tag === "INPUT" || tag === "BUTTON" ? field.type : "", name = field.getAttribute("name") || "";
      if (/^(submit|image|reset|button)$/.test(kind) && field !== submitter) return;
      if (/^(checkbox|radio)$/.test(kind) && !field.checked) return;
      if (kind === "image") {
        add(name ? name + ".x" : "x", "0");
        add(name ? name + ".y" : "y", "0");
      } else if (!name) {
        return;
      } else if (tag === "SELECT") {
        Array.from(field.selectedOptions).forEach(function (option) {
          if (!option.disabled && !option.closest("optgroup[disabled]")) add(name, option.value);
        });
      } else if (/^(checkbox|radio)$/.test(kind)) {
        add(name, field.hasAttribute("value") ? field.getAttribute("value") : "on");
      } else if (kind === "file") {
        var files = Array.from(field.files || []);
        if (!files.length) files = [new File([], "", { type: "application/octet-stream" })];
        files.forEach(function (file) { add(name, file); });
      } else if (kind === "hidden" && name.toLowerCase() === "_charset_") {
        add(name, "UTF-8");
      } else {
        add(name, String(field.value));
      }
    });
  };
  var FormData = class FormData {
    constructor(form, submitter) {
      this.__lib_list = [];
      if (form === undefined) return;
      if (!(form instanceof HTMLFormElement)) throw new TypeError("Failed to construct 'FormData': parameter 1 is not of type 'HTMLFormElement'.");
      if (submitter !== undefined && submitter !== null) {
        if (!host.request("isSubmitButton", submitter)) throw new TypeError("Failed to construct 'FormData': the specified element is not a submit button.");
        if (submitter.form !== form) throw new DOMException("The specified element is not owned by this form element.", "NotFoundError");
      }
      if (filling.has(form)) throw new DOMException("The form is constructing its entry list.", "InvalidStateError");
      filling.add(form);
      try {
        fill(this, form, submitter);
        form.dispatchEvent(new FormDataReady("formdata", { bubbles: true, formData: this }));
      } finally { filling.delete(form); }
    }
    append(name, value, file) {
      if (value instanceof Blob && !(value instanceof File)) value = new File([value], file || "blob", { type: value.type });
      this.__lib_list.push([String(name), value instanceof Blob ? value : String(value)]);
    }
    delete(name) { this.__lib_list = this.__lib_list.filter(function (pair) { return pair[0] !== String(name); }); }
    get(name) { var found = this.__lib_list.find(function (pair) { return pair[0] === String(name); }); return found ? found[1] : null; }
    getAll(name) { return this.__lib_list.filter(function (pair) { return pair[0] === String(name); }).map(function (pair) { return pair[1]; }); }
    has(name) { return this.get(name) !== null; }
    set(name, value, file) {
      var at = this.__lib_list.findIndex(function (pair) { return pair[0] === String(name); });
      this.delete(name);
      this.append(name, value, file);
      if (at >= 0) this.__lib_list.splice(at, 0, this.__lib_list.pop());
    }
    get [Symbol.toStringTag]() { return "FormData"; }
  };
  hidden(FormData.prototype, listed(function (data) { return data.__lib_list.slice(); }));

  var crlf = function (text) { return text.replace(/\r\n?|\n/g, "\r\n"); };
  // What a submitted form sends for `data`, encoded as its `enctype` says.
  host.encodeForm = function (data, enctype) {
    if (enctype === "multipart/form-data") return bodyOf(data);
    var pairs = data.__lib_list.map(function (entry) {
      return [crlf(entry[0]), crlf(entry[1] instanceof Blob ? entry[1].name : entry[1])];
    });
    if (enctype === "text/plain") {
      return { text: pairs.map(function (pair) { return pair[0] + "=" + pair[1] + "\r\n"; }).join(""), type: enctype };
    }
    return { text: String(new URLSearchParams(pairs)), type: "application/x-www-form-urlencoded" };
  };
  // The entries of `form`; null while a `formdata` listener of it is running.
  host.entriesOf = function (form, submitter) { return filling.has(form) ? null : new FormData(form, submitter); };
  // The text and the media type a request or response body is sent as.
  var bodyOf = function (body) {
    if (body === undefined || body === null) return { text: null, type: null };
    if (body instanceof Blob) return { text: body.__lib_data, type: body.type || null };
    if (body instanceof ReadableStream) return { text: null, type: null, stream: body };
    if (body instanceof URLSearchParams) return { text: String(body), type: "application/x-www-form-urlencoded;charset=UTF-8" };
    if (body instanceof FormData) {
      var mark = "----LumenFormBoundary" + crypto.randomUUID().replace(/-/g, "").slice(0, 16), parts = [];
      var quoted = function (text) { return text.replace(/\n/g, "%0A").replace(/\r/g, "%0D").replace(/"/g, "%22"); };
      body.__lib_list.forEach(function (entry) {
        var value = entry[1], file = value instanceof Blob;
        var text = "--" + mark + "\r\nContent-Disposition: form-data; name=\"" + quoted(crlf(entry[0])) + "\"";
        if (file) text += "; filename=\"" + quoted(value.name) + "\"\r\nContent-Type: " + (value.type || "application/octet-stream");
        parts.push(text + "\r\n\r\n", file ? partOf(value) : crlf(value), "\r\n");
      });
      return { text: joined(parts.concat("--" + mark + "--\r\n")), type: "multipart/form-data; boundary=" + mark };
    }
    if (isBinary(body)) return { text: asBytes(body).slice(), type: null };
    return { text: String(body), type: "text/plain;charset=UTF-8" };
  };
  // The body of a request or response, which can be read once.
  var takeBody = function (owner) {
    if (owner.__lib_used) return NativePromise.reject(new TypeError("body stream already read"));
    owner.__lib_used = true;
    if (owner.__lib_body === null && owner.__lib_stream) {
      var reader = owner.__lib_stream.getReader(), out = [];
      var step = function (chunk) {
        if (chunk.done) return joined(out);
        out.push(partOf(chunk.value));
        return reader.read().then(step);
      };
      return reader.read().then(step);
    }
    return NativePromise.resolve(owner.__lib_body || "");
  };
  // `text()`, `json()` and the other ways to read a body, once.
  var readable = {
    get bodyUsed() { return !!this.__lib_used; },
    get body() {
      if (this.__lib_stream) return this.__lib_stream;
      var text = this.__lib_body, owner = this;
      if (text === null) return null;
      var stream = new ReadableStream({
        start(controller) {
          if (text.length) controller.enqueue(asBytes(text));
          controller.close();
        }
      });
      stream.__lib_on_disturb = function () { owner.__lib_used = true; };
      return this.__lib_stream = stream;
    },
    text() { return takeBody(this).then(asText); },
    json() { return this.text().then(function (text) { return JSON.parse(text); }); },
    bytes() { return takeBody(this).then(function (held) { return asBytes(held).slice(); }); },
    arrayBuffer() { return this.bytes().then(function (bytes) { return bytes.buffer; }); },
    blob() { var type = this.headers.get("content-type") || ""; return takeBody(this).then(function (held) { return new Blob([held], { type: type }); }); },
    formData() {
      return this.text().then(function (text) {
        var data = new FormData();
        new URLSearchParams(text).forEach(function (value, name) { data.append(name, value); });
        return data;
      });
    }
  };
  var referrerPolicies = ["", "no-referrer", "no-referrer-when-downgrade", "same-origin", "origin", "strict-origin", "origin-when-cross-origin", "strict-origin-when-cross-origin", "unsafe-url"];
  var requestOptions = ["method", "headers", "body", "referrer", "referrerPolicy", "mode", "credentials", "cache", "redirect", "integrity", "keepalive", "signal", "priority", "duplex", "window"];
  // The referrer a page asks for: "" for none, an address of its own origin, or its own.
  var referrerOf = function (given) {
    given = String(given);
    if (given === "") return "";
    var parsed = new URL(given, document.baseURI);
    return parsed.href === "about:client" || parsed.origin !== location.origin ? "about:client" : parsed.href;
  };
  var Request = class Request {
    constructor(input, init) {
      init = init || {};
      var from = input instanceof Request ? input : {};
      // A `data:` URL is already absolute, and may be longer than other URLs can be.
      var address = from.__lib_url || String(input);
      this.url = this.__lib_url = /^\s*data:/i.test(address) ? address.trim() : new URL(address, document.baseURI).href;
      this.method = String(init.method || from.method || "GET").toUpperCase();
      this.headers = new Headers(init.headers || from.headers);
      this.__lib_signal = init.signal || from.__lib_signal || new AbortController().signal;
      var self = this;
      Object.entries({ mode: "cors", credentials: "same-origin", cache: "default", redirect: "follow", integrity: "", keepalive: false, priority: "auto", destination: "", duplex: "half" }).forEach(function (pair) {
        self[pair[0]] = init[pair[0]] !== undefined ? init[pair[0]] : from[pair[0]] !== undefined ? from[pair[0]] : pair[1];
      });
      // Any option makes the request the page's own: what `input` said of its referrer is gone.
      var changed = requestOptions.some(function (name) { return init[name] !== undefined; });
      this.referrer = init.referrer !== undefined ? referrerOf(init.referrer) : changed || from.__lib_referrer === undefined ? "about:client" : from.__lib_referrer;
      this.referrerPolicy = init.referrerPolicy !== undefined ? String(init.referrerPolicy) : changed || from.__lib_policy === undefined ? "" : from.__lib_policy;
      if (!referrerPolicies.includes(this.referrerPolicy)) throw new TypeError("The provided value '" + this.referrerPolicy + "' is not a valid enum value of type ReferrerPolicy.");
      this.__lib_referrer = this.referrer;
      this.__lib_policy = this.referrerPolicy;
      var body = init.body !== undefined ? bodyOf(init.body) : { text: from.__lib_body === undefined ? null : from.__lib_body, type: null };
      if (body.text !== null && /^(GET|HEAD)$/.test(this.method)) throw new TypeError("Request with GET/HEAD method cannot have body.");
      this.__lib_body = body.text;
      if (body.type && !this.headers.has("content-type")) this.headers.set("content-type", body.type);
    }
    clone() { return new Request(this); }
    get [Symbol.toStringTag]() { return "Request"; }
  };
  var Response = class Response {
    constructor(body, init) {
      init = init || {};
      var status = init.status === undefined ? 200 : Number(init.status);
      if (status !== 0 && (status < 200 || status > 599)) throw new RangeError("The status provided (" + status + ") is outside the range [200, 599].");
      this.status = status;
      this.statusText = init.statusText === undefined ? "" : String(init.statusText);
      this.headers = new Headers(init.headers);
      this.ok = status >= 200 && status < 300;
      this.redirected = false;
      this.type = "default";
      this.url = "";
      var held = bodyOf(body);
      this.__lib_body = held.text;
      if (held.stream) this.__lib_stream = held.stream;
      if (held.type && !this.headers.has("content-type")) this.headers.set("content-type", held.type);
    }
    clone() {
      if (this.__lib_used) throw new TypeError("Response body is already used");
      var body = this.__lib_body;
      if (body === null && this.__lib_stream) {
        var pair = this.__lib_stream.tee();
        this.__lib_stream = pair[0];
        body = pair[1];
      }
      var copied = new Response(body, { status: this.status, statusText: this.statusText, headers: this.headers });
      copied.url = this.url; copied.type = this.type; copied.redirected = this.redirected;
      return copied;
    }
    static json(data, init) {
      var made = new Response(JSON.stringify(data), init);
      made.headers.set("content-type", "application/json");
      return made;
    }
    static error() { var made = new Response(null, { status: 0 }); made.type = "error"; return made; }
    static redirect(url, status) { return new Response(null, { status: status || 302, headers: { location: url } }); }
    get [Symbol.toStringTag]() { return "Response"; }
  };
  attributes(Request, "signal");
  hidden(Request.prototype, readable);
  hidden(Response.prototype, readable);
  var nativeFetch = global.fetch, NativeController = global.AbortController;
  var fetch = function fetch(input) {
    var init = arguments[1];
    return new NativePromise(function (resolve, reject) {
      var request = new Request(input, init), signal = request.__lib_signal;
      if (signal.aborted) return reject(signal.reason);
      // What the request was built with: pages may redefine `request.url`.
      var url = request.__lib_url, running = new NativeController();
      signal.addEventListener("abort", function () { running.abort(); reject(signal.reason); });
      if (url.startsWith("blob:")) {
        var blob = blobs.get(url);
        if (!blob) return reject(new TypeError("Failed to fetch"));
        return resolve(new Response(blob));
      }
      var headers = {};
      request.headers.forEach(function (value, name) { headers[name] = value; });
      var options = { method: request.method, headers: headers, credentials: request.credentials, mode: request.mode, signal: running.signal, referrer: request.__lib_referrer, referrerPolicy: request.__lib_policy };
      if (request.__lib_body !== null) options.body = request.__lib_body;
      var failed = function (error) {
        reject(error instanceof Error ? error : new TypeError("Failed to fetch: " + error));
      };
      nativeFetch(url, options).then(function (got) {
        got.text().then(function (text) {
          var opaque = got.type === "opaque" || got.status === 0;
          var bare = opaque || /^(204|205|304)$/.test(got.status);
          var made = new Response(bare ? null : got.__lumen_bytes || text, {
            status: opaque ? 0 : got.status,
            statusText: opaque ? "" : got.statusText || "",
            headers: opaque ? [] : got.headers.__lumen_headers
          });
          if (opaque || !got.headers.has("content-type")) made.headers.delete("content-type");
          made.url = opaque ? "" : got.url || url;
          made.type = opaque ? "opaque" : "basic";
          made.redirected = !opaque && made.url !== url;
          resolve(made);
        }, failed);
      }, failed);
    });
  };
  expose({ Headers: Headers, FormData: FormData, Request: Request, Response: Response });
  global.fetch = fetch;

  // ---- AbortSignal ---------------------------------------------------------------------
  var abortReason = function (reason) {
    return reason === undefined ? new DOMException("signal is aborted without reason", "AbortError") : reason;
  };
  // Only this file can make a signal: it knows the key.
  var key = {};
  var AbortSignal = class AbortSignal extends EventTarget {
    constructor(given) {
      super();
      if (given !== key) illegal();
      this.aborted = false;
      this.reason = undefined;
    }
    throwIfAborted() { if (this.aborted) throw this.reason; }
    static abort(reason) { var made = new AbortController(); made.abort(reason); return made.signal; }
    static timeout(ms) {
      var made = new AbortController();
      setTimeout(function () { made.abort(new DOMException("signal timed out", "TimeoutError")); }, ms);
      return made.signal;
    }
    static any(signals) {
      var made = new AbortController();
      for (let signal of signals) {
        if (signal.aborted) { made.abort(signal.reason); break; }
        signal.addEventListener("abort", function () { made.abort(signal.reason); }, { once: true });
      }
      return made.signal;
    }
    get [Symbol.toStringTag]() { return "AbortSignal"; }
  };
  handlers(AbortSignal, "abort");
  var AbortController = class AbortController {
    constructor() { this.__lib_signal = new AbortSignal(key); }
    get signal() { return this.__lib_signal; }
    abort(reason) {
      var signal = this.__lib_signal;
      if (signal.aborted) return;
      signal.aborted = true;
      signal.reason = abortReason(reason);
      signal.dispatchEvent(new Event("abort"));
    }
    get [Symbol.toStringTag]() { return "AbortController"; }
  };
  expose({ AbortSignal: AbortSignal, AbortController: AbortController });

  // ---- Streams -------------------------------------------------------------------------
  var ReadableStream = class ReadableStream {
    constructor(source, strategy) {
      var stream = this;
      source = source || {};
      this.__lib_queue = [];
      this.__lib_state = "readable";
      this.__lib_waiting = [];
      this.__lib_source = source;
      this.__lib_closed = NativePromise.withResolvers();
      this.locked = false;
      this.__lib_closed.promise.catch(function () {});
      var controller = this.__lib_controller = {
        get desiredSize() { return stream.__lib_state === "readable" ? 1 - stream.__lib_queue.length : 0; },
        enqueue(chunk) {
          if (stream.__lib_state !== "readable") throw new TypeError("the stream is closed");
          var waiting = stream.__lib_waiting.shift();
          if (waiting) waiting.resolve({ value: chunk, done: false }); else stream.__lib_queue.push(chunk);
        },
        close() {
          if (stream.__lib_state !== "readable") return;
          stream.__lib_state = "closed";
          stream.__lib_waiting.splice(0).forEach(function (waiting) { waiting.resolve({ value: undefined, done: true }); });
          stream.__lib_closed.resolve();
        },
        error(reason) {
          if (stream.__lib_state !== "readable") return;
          stream.__lib_state = "errored";
          stream.__lib_error = reason;
          stream.__lib_waiting.splice(0).forEach(function (waiting) { waiting.reject(reason); });
          stream.__lib_closed.reject(reason);
        }
      };
      var begun = source.start ? source.start(controller) : undefined;
      this.__lib_ready = NativePromise.resolve(begun).catch(function (error) { controller.error(error); });
    }
    static from(items) {
      var iterator = (items[Symbol.asyncIterator] || items[Symbol.iterator]).call(items);
      return new ReadableStream({ async pull(c) { var step = await iterator.next(); if (step.done) c.close(); else c.enqueue(step.value); } });
    }
    __lib_read() {
      var stream = this;
      if (stream.__lib_queue.length) return NativePromise.resolve({ value: stream.__lib_queue.shift(), done: false });
      if (stream.__lib_state === "closed") return NativePromise.resolve({ value: undefined, done: true });
      if (stream.__lib_state === "errored") return NativePromise.reject(stream.__lib_error);
      var waiting = NativePromise.withResolvers();
      stream.__lib_waiting.push(waiting);
      if (stream.__lib_source.pull) {
        stream.__lib_ready.then(function () {
          if (stream.__lib_state === "readable") return stream.__lib_source.pull(stream.__lib_controller);
        }).catch(function (error) { stream.__lib_controller.error(error); });
      }
      return waiting.promise;
    }
    getReader() {
      if (this.locked) throw new TypeError("ReadableStream is locked");
      this.locked = true;
      if (this.__lib_on_disturb) { var cb = this.__lib_on_disturb; this.__lib_on_disturb = null; cb(); }
      var stream = this;
      return {
        read() { return stream.__lib_read(); },
        releaseLock() { stream.locked = false; },
        cancel(reason) { return stream.cancel(reason); },
        get closed() { return stream.__lib_closed.promise; }
      };
    }
    cancel(reason) {
      if (this.__lib_on_disturb) { var cb = this.__lib_on_disturb; this.__lib_on_disturb = null; cb(); }
      this.__lib_controller.close();
      this.__lib_queue = [];
      return NativePromise.resolve(this.__lib_source.cancel && this.__lib_source.cancel(reason));
    }
    tee() {
      var reader = this.getReader(), halves = [], pending = null;
      var pull = function () {
        if (!pending) {
          pending = reader.read().then(function (step) {
            pending = null;
            halves.forEach(function (c) { if (step.done) c.close(); else c.enqueue(step.value); });
          });
        }
        return pending;
      };
      var half = function () { return new ReadableStream({ start(c) { halves.push(c); }, pull: pull }); };
      return [half(), half()];
    }
    pipeThrough(pair) { this.pipeTo(pair.writable).catch(function () {}); return pair.readable; }
    async pipeTo(target) {
      var reader = this.getReader(), writer = target.getWriter();
      for (;;) {
        var step = await reader.read();
        if (step.done) break;
        await writer.write(step.value);
      }
      await writer.close();
    }
    async *[Symbol.asyncIterator]() {
      var reader = this.getReader();
      for (;;) {
        var step = await reader.read();
        if (step.done) return;
        yield step.value;
      }
    }
    get [Symbol.toStringTag]() { return "ReadableStream"; }
  };
  var WritableStream = class WritableStream {
    constructor(sink) {
      this.__lib_sink = sink || {};
      this.locked = false;
      this.__lib_tail = NativePromise.resolve(this.__lib_sink.start && this.__lib_sink.start({ error() {} }));
    }
    getWriter() {
      var stream = this, sink = this.__lib_sink, done = NativePromise.withResolvers();
      stream.locked = true;
      var next = function (step) { return stream.__lib_tail = stream.__lib_tail.then(step); };
      return {
        desiredSize: 1, ready: NativePromise.resolve(), closed: done.promise,
        write(chunk) { return next(function () { return sink.write && sink.write(chunk, {}); }); },
        close() { return next(function () { return sink.close && sink.close(); }).then(function () { done.resolve(); }); },
        abort(reason) { return NativePromise.resolve(sink.abort && sink.abort(reason)); },
        releaseLock() { stream.locked = false; }
      };
    }
    close() { return this.getWriter().close(); }
    abort(reason) { return this.getWriter().abort(reason); }
  };
  var TransformStream = class TransformStream {
    constructor(transformer) {
      transformer = transformer || {};
      var controller;
      this.readable = new ReadableStream({ start(c) { controller = c; c.terminate = c.close; } });
      if (transformer.start) transformer.start(controller);
      this.writable = new WritableStream({
        write(chunk) { return transformer.transform ? transformer.transform(chunk, controller) : controller.enqueue(chunk); },
        async close() { if (transformer.flush) await transformer.flush(controller); controller.close(); }
      });
    }
  };
  expose({
    ReadableStream: ReadableStream, WritableStream: WritableStream, TransformStream: TransformStream,
    TextDecoderStream: class TextDecoderStream extends TransformStream {
      constructor(label) { var decoder = new TextDecoder(label); super({ transform(chunk, c) { c.enqueue(decoder.decode(chunk)); } }); this.encoding = "utf-8"; }
    },
    TextEncoderStream: class TextEncoderStream extends TransformStream {
      constructor() { super({ transform(chunk, c) { c.enqueue(utf8.encode(String(chunk))); } }); this.encoding = "utf-8"; }
    },
    CountQueuingStrategy: class CountQueuingStrategy { constructor(o) { this.highWaterMark = o.highWaterMark; } size() { return 1; } },
    ByteLengthQueuingStrategy: class ByteLengthQueuingStrategy { constructor(o) { this.highWaterMark = o.highWaterMark; } size(chunk) { return chunk.byteLength; } }
  });

  // ---- XMLHttpRequest ------------------------------------------------------------------
  var NativeRequest = XMLHttpRequest;
  var xhrEvents = "loadstart progress abort error load timeout loadend";
  var XMLHttpRequestEventTarget = class XMLHttpRequestEventTarget extends EventTarget {};
  handlers(XMLHttpRequestEventTarget, xhrEvents);
  var XMLHttpRequestUpload = class XMLHttpRequestUpload extends XMLHttpRequestEventTarget {};
  var Xhr = class XMLHttpRequest extends XMLHttpRequestEventTarget {
    constructor() {
      super();
      var self = this, inner = new NativeRequest();
      this.__lib_inner = inner;
      this.__lib_upload = new XMLHttpRequestUpload();
      this.__lib_settings = { timeout: 0, withCredentials: false, responseType: "" };
      inner.onreadystatechange = function () { self.dispatchEvent(new Event("readystatechange")); };
      xhrEvents.split(" ").forEach(function (kind) {
        inner["on" + kind] = function () {
          var size = typeof inner.responseText === "string" ? inner.responseText.length : 0;
          self.dispatchEvent(new ProgressEvent(kind, { loaded: size, total: size, lengthComputable: kind !== "error" }));
        };
      });
    }
    get readyState() { return this.__lib_inner.readyState; }
    get status() { return this.__lib_inner.status; }
    get statusText() { return this.__lib_inner.statusText; }
    get responseURL() { return this.__lib_inner.responseURL; }
    get upload() { return this.__lib_upload; }
    get responseText() {
      var type = this.responseType;
      if (type !== "" && type !== "text") throw new DOMException("The value is only accessible if the object's 'responseType' is '' or 'text'", "InvalidStateError");
      return this.__lib_inner.responseText;
    }
    get response() {
      var type = this.responseType, text = this.__lib_inner.responseText;
      if (type === "" || type === "text") return text;
      if (this.readyState !== 4 || this.status === 0) return null;
      if (this.__lib_parsed !== undefined) return this.__lib_parsed;
      var value = null, bytes = this.__lib_inner.__lumen_xhr_bytes || text;
      if (type === "json") { try { value = JSON.parse(text); } catch (_) { value = null; } }
      else if (type === "document") value = this.responseXML;
      else if (type === "blob") value = new Blob([bytes], { type: this.getResponseHeader("content-type") || "" });
      else if (type === "arraybuffer") value = asBytes(bytes).slice().buffer;
      return this.__lib_parsed = value;
    }
    get responseXML() {
      var type = (this.getResponseHeader("content-type") || "").split(";")[0];
      if (this.readyState !== 4 || !/xml$|html$/.test(type)) return null;
      return new DOMParser().parseFromString(this.__lib_inner.responseText, type);
    }
    get responseType() { return this.__lib_settings.responseType; }
    set responseType(value) { if (/^(arraybuffer|blob|document|json|text|)$/.test(value)) this.__lib_settings.responseType = String(value); }
    get timeout() { return this.__lib_settings.timeout; }
    set timeout(value) { this.__lib_settings.timeout = Number(value); this.__lib_inner.timeout = Number(value); }
    get withCredentials() { return this.__lib_settings.withCredentials; }
    set withCredentials(value) { this.__lib_settings.withCredentials = !!value; this.__lib_inner.withCredentials = !!value; }
    open(method, url, async, user, password) {
      this.__lib_parsed = undefined;
      return this.__lib_inner.open(method, String(url), async === undefined ? true : !!async, user, password);
    }
    setRequestHeader(name, value) {
      if (String(name).toLowerCase() === "content-type") this.__lib_typed = true;
      return this.__lib_inner.setRequestHeader(String(name), String(value));
    }
    send(body) {
      var held = body instanceof Node ? { text: new XMLSerializer().serializeToString(body), type: "application/xml" } : bodyOf(body);
      if (held.type && !this.__lib_typed) this.setRequestHeader("content-type", held.type);
      return this.__lib_inner.send(held.text);
    }
    abort() { return this.__lib_inner.abort(); }
    getResponseHeader(name) { return this.__lib_inner.getResponseHeader(String(name)); }
    getAllResponseHeaders() { return this.__lib_inner.getAllResponseHeaders(); }
    overrideMimeType() {}
    get [Symbol.toStringTag]() { return "XMLHttpRequest"; }
  };
  handlers(Xhr, "readystatechange");
  [Xhr, Xhr.prototype].forEach(function (holder) {
    hidden(holder, { UNSENT: 0, OPENED: 1, HEADERS_RECEIVED: 2, LOADING: 3, DONE: 4 });
  });
  expose({ XMLHttpRequestEventTarget: XMLHttpRequestEventTarget, XMLHttpRequestUpload: XMLHttpRequestUpload, XMLHttpRequest: Xhr });

  // ---- Connections Lumen does not open: they fail the way a blocked network does ---------
  var failing = function (name, events, constants, shape) {
    var type = class extends EventTarget {
      constructor(url) {
        super();
        this.url = url === undefined ? "" : new URL(String(url), document.baseURI).href;
        this.readyState = 0;
        var self = this;
        later(function () {
          if (self.readyState !== 0) return;
          self.readyState = constants.CLOSED === undefined ? 0 : constants.CLOSED;
          self.dispatchEvent(new Event("error"));
          if (name === "WebSocket") self.dispatchEvent(new CloseEvent("close", { code: 1006 }));
        });
      }
      close() { if (constants.CLOSED !== undefined) this.readyState = constants.CLOSED; }
    };
    Object.defineProperty(type, "name", { value: name });
    hidden(type, constants);
    hidden(type.prototype, constants);
    hidden(type.prototype, shape);
    handlers(type, events);
    missing(global, { [name]: type });
  };
  failing("WebSocket", "open message error close", { CONNECTING: 0, OPEN: 1, CLOSING: 2, CLOSED: 3 }, {
    send() { if (this.readyState === 0) throw new DOMException("Still in CONNECTING state", "InvalidStateError"); },
    bufferedAmount: 0, extensions: "", protocol: "", binaryType: "blob"
  });
  failing("EventSource", "open message error", { CONNECTING: 0, OPEN: 1, CLOSED: 2 }, { withCredentials: false });
  failing("Worker", "message messageerror error", {}, { postMessage() {}, terminate() {} });
  failing("SharedWorker", "error", {}, { get port() { return new MessageChannel().port1; } });
  interfaces("IDBFactory IDBDatabase IDBObjectStore IDBTransaction IDBRequest IDBOpenDBRequest IDBCursor IDBIndex IDBKeyRange Cache CacheStorage");
  Object.setPrototypeOf(global.IDBRequest.prototype, EventTarget.prototype);
  Object.setPrototypeOf(global.IDBOpenDBRequest.prototype, global.IDBRequest.prototype);
  var request = function (error) {
    var made = new EventTarget();
    Object.setPrototypeOf(made, global.IDBOpenDBRequest.prototype);
    Object.assign(made, { result: undefined, error: null, readyState: "pending", onerror: null, onsuccess: null, onupgradeneeded: null, onblocked: null });
    later(function () {
      made.readyState = "done";
      made.error = new DOMException(error, "InvalidStateError");
      var event = new Event("error");
      made.dispatchEvent(event);
      if (made.onerror) made.onerror(event);
    });
    return made;
  };
  missing(global, {
    indexedDB: {
      open() { return request("IndexedDB is not available"); },
      deleteDatabase() { return request("IndexedDB is not available"); },
      databases() { return NativePromise.resolve([]); },
      cmp(a, b) { return a < b ? -1 : a > b ? 1 : 0; }
    },
    caches: {
      open() { return NativePromise.reject(new DOMException("Cache storage is not available", "SecurityError")); },
      match() { return NativePromise.resolve(undefined); }, has() { return NativePromise.resolve(false); },
      keys() { return NativePromise.resolve([]); }, delete() { return NativePromise.resolve(false); }
    }
  });
  var Notification = class Notification extends EventTarget {
    constructor(title, options) { super(); this.title = title; Object.assign(this, options); later(() => this.dispatchEvent(new Event("error"))); }
    close() {}
    static requestPermission(callback) { if (callback) callback("denied"); return NativePromise.resolve("denied"); }
  };
  hidden(Notification, { permission: "default", maxActions: 0 });
  handlers(Notification, "click show error close");
  missing(global, { Notification: Notification });

  // ---- crypto.subtle: digests ----------------------------------------------------------
  var rotate = function (value, by) { return (value >>> by) | (value << (32 - by)); };
  var roots = function (count, power) {
    var out = [], candidate = 2;
    while (out.length < count) {
      var prime = true;
      for (var d = 2; d * d <= candidate; d++) if (candidate % d === 0) { prime = false; break; }
      if (prime) out.push((Math.pow(candidate, power) % 1) * 4294967296 | 0);
      candidate++;
    }
    return out;
  };
  var padded = function (bytes) {
    var words = [], size = bytes.length;
    for (var i = 0; i < size; i++) words[i >> 2] = (words[i >> 2] || 0) | (bytes[i] << (24 - (i % 4) * 8));
    words[size >> 2] = (words[size >> 2] || 0) | (0x80 << (24 - (size % 4) * 8));
    var total = ((size + 8 >> 6) + 1) * 16;
    for (var j = 0; j < total; j++) words[j] = words[j] || 0;
    words[total - 2] = Math.floor(size / 536870912);
    words[total - 1] = (size << 3) | 0;
    return words;
  };
  var constants = null;
  var sha256 = function (bytes) {
    var k = constants || (constants = roots(64, 1 / 3)), h = roots(8, 1 / 2), words = padded(bytes), w = [];
    for (var at = 0; at < words.length; at += 16) {
      var [a, b, c, d, e, f, g, i] = h;
      for (var t = 0; t < 64; t++) {
        if (t < 16) w[t] = words[at + t];
        else {
          var x = w[t - 15], y = w[t - 2];
          w[t] = (w[t - 16] + (rotate(x, 7) ^ rotate(x, 18) ^ (x >>> 3)) + w[t - 7] + (rotate(y, 17) ^ rotate(y, 19) ^ (y >>> 10))) | 0;
        }
        var one = (i + (rotate(e, 6) ^ rotate(e, 11) ^ rotate(e, 25)) + ((e & f) ^ (~e & g)) + k[t] + w[t]) | 0;
        var two = ((rotate(a, 2) ^ rotate(a, 13) ^ rotate(a, 22)) + ((a & b) ^ (a & c) ^ (b & c))) | 0;
        i = g; g = f; f = e; e = (d + one) | 0; d = c; c = b; b = a; a = (one + two) | 0;
      }
      [a, b, c, d, e, f, g, i].forEach(function (value, n) { h[n] = (h[n] + value) | 0; });
    }
    return h;
  };
  var sha1 = function (bytes) {
    var h = [0x67452301, 0xefcdab89 | 0, 0x98badcfe | 0, 0x10325476, 0xc3d2e1f0 | 0], words = padded(bytes), w = [];
    for (var at = 0; at < words.length; at += 16) {
      var [a, b, c, d, e] = h;
      for (var t = 0; t < 80; t++) {
        w[t] = t < 16 ? words[at + t] : rotate(w[t - 3] ^ w[t - 8] ^ w[t - 14] ^ w[t - 16], 31);
        var mix = t < 20 ? ((b & c) | (~b & d)) + 0x5a827999 : t < 40 ? (b ^ c ^ d) + 0x6ed9eba1 : t < 60 ? ((b & c) | (b & d) | (c & d)) + 0x8f1bbcdc : (b ^ c ^ d) + 0xca62c1d6;
        var next = (rotate(a, 27) + mix + e + w[t]) | 0;
        e = d; d = c; c = rotate(b, 2); b = a; a = next;
      }
      [a, b, c, d, e].forEach(function (value, n) { h[n] = (h[n] + value) | 0; });
    }
    return h;
  };
  var unsupported = function () {
    return NativePromise.reject(new DOMException("The operation is not supported", "NotSupportedError"));
  };
  var subtle = {
    digest(algorithm, data) {
      var name = String(algorithm && algorithm.name || algorithm).toUpperCase();
      var run = name === "SHA-256" ? sha256 : name === "SHA-1" ? sha1 : null;
      if (!run) return unsupported();
      var out = new Uint8Array(run === sha1 ? 20 : 32);
      run(Array.from(asBytes(data))).forEach(function (word, n) {
        for (var i = 0; i < 4; i++) out[n * 4 + i] = (word >>> (24 - i * 8)) & 255;
      });
      return NativePromise.resolve(out.buffer);
    }
  };
  "encrypt decrypt sign verify generateKey deriveKey deriveBits importKey exportKey wrapKey unwrapKey".split(" ").forEach(function (name) { subtle[name] = unsupported; });
  if (crypto.subtle === undefined) crypto.subtle = subtle;

  // ---- performance, navigator, screen and window -----------------------------------------
  class IntersectionObserver {
    constructor(callback, options) {
      if (typeof callback !== "function") throw new TypeError("IntersectionObserver callback must be a function");
      options = options || {};
      this.root = options.root || null;
      this.rootMargin = options.rootMargin || "0px 0px 0px 0px";
      var t = options.threshold;
      this.thresholds = Array.isArray(t) ? t.slice() : [t === undefined ? 0 : Number(t)];
    }
    observe() {}
    unobserve() {}
    disconnect() {}
    takeRecords() { return []; }
  }
  class ResizeObserver {
    constructor(callback) {
      if (typeof callback !== "function") throw new TypeError("ResizeObserver callback must be a function");
    }
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  class PerformanceObserver {
    constructor(callback) {
      if (typeof callback !== "function") throw new TypeError("PerformanceObserver callback must be a function");
    }
    observe() {}
    disconnect() {}
    takeRecords() { return []; }
  }
  PerformanceObserver.supportedEntryTypes = [];
  class ReportingObserver {
    constructor(callback) {
      if (typeof callback !== "function") throw new TypeError("ReportingObserver callback must be a function");
    }
    observe() {}
    disconnect() {}
    takeRecords() { return []; }
  }
  expose({
    IntersectionObserver: IntersectionObserver,
    ResizeObserver: ResizeObserver,
    PerformanceObserver: PerformanceObserver,
    ReportingObserver: ReportingObserver
  });

  interfaces("Performance PerformanceEntry PerformanceMark PerformanceMeasure PerformanceNavigationTiming PerformanceResourceTiming PerformanceNavigation CryptoKey SubtleCrypto MessagePort CSSAnimation CSSTransition SpeechSynthesisVoice IntersectionObserverEntry ResizeObserverEntry MutationRecord MediaError MediaSource MediaStream MediaRecorder RTCPeerConnection ServiceWorker ServiceWorkerContainer ServiceWorkerRegistration TimeRanges TextMetrics CustomElementRegistry NamedNodeMap WebGLRenderingContext WebGL2RenderingContext CanvasRenderingContext2D CanvasGradient CanvasPattern Geolocation Clipboard Permissions PermissionStatus Plugin PluginArray MimeType MimeTypeArray External BarProp VisualViewport ScreenOrientation TrustedHTML TrustedScript TrustedScriptURL NavigatorUAData Scheduler PushManager PaymentRequest Credential PublicKeyCredential ReadableStreamDefaultReader ReadableStreamDefaultController WritableStreamDefaultWriter NetworkInformation HighlightRegistry");
  attributes(global.IntersectionObserverEntry, "time rootBounds boundingClientRect intersectionRect isIntersecting intersectionRatio target");
  var TaskController = class TaskController extends AbortController {
    constructor(options) { super(); this.signal.priority = (options && options.priority) || "user-visible"; }
    setPriority(priority) { this.signal.priority = String(priority); }
  };
  var SpeechSynthesisUtterance = class SpeechSynthesisUtterance extends EventTarget {
    constructor(text) { super(); this.text = text === undefined ? "" : String(text); this.lang = ""; this.voice = null; this.volume = 1; this.rate = 1; this.pitch = 1; this.onstart = null; this.onend = null; this.onerror = null; this.onpause = null; this.onresume = null; this.onmark = null; this.onboundary = null; }
  };
  var SpeechSynthesis = class SpeechSynthesis extends EventTarget {
    constructor() { super(); this.pending = false; this.speaking = false; this.paused = false; this.onvoiceschanged = null; }
    getVoices() { return []; }
    speak() {}
    cancel() {}
    pause() {}
    resume() {}
    get [Symbol.toStringTag]() { return "SpeechSynthesis"; }
  };
  expose({ SpeechSynthesis: SpeechSynthesis });
  if (global.speechSynthesis === undefined) global.speechSynthesis = new SpeechSynthesis();
  var ImageBitmap = class ImageBitmap {
    constructor(width, height) {
      this.__lib_width = Number(width) || 0;
      this.__lib_height = Number(height) || 0;
      this.__lib_closed = false;
    }
    get width() { return this.__lib_closed ? 0 : this.__lib_width; }
    get height() { return this.__lib_closed ? 0 : this.__lib_height; }
    close() { this.__lib_closed = true; }
    get [Symbol.toStringTag]() { return "ImageBitmap"; }
  };
  var OffscreenCanvas = class OffscreenCanvas extends EventTarget {
    constructor(width, height) {
      super();
      this.__lib_width = Number(width) || 0;
      this.__lib_height = Number(height) || 0;
      this.__lib_canvas = null;
    }
    get width() { return this.__lib_canvas ? this.__lib_canvas.width : this.__lib_width; }
    set width(v) {
      var n = Number(v) || 0;
      this.__lib_width = n;
      if (this.__lib_canvas) this.__lib_canvas.width = n;
    }
    get height() { return this.__lib_canvas ? this.__lib_canvas.height : this.__lib_height; }
    set height(v) {
      var n = Number(v) || 0;
      this.__lib_height = n;
      if (this.__lib_canvas) this.__lib_canvas.height = n;
    }
    getContext(type, options) {
      if (String(type || "").toLowerCase() === "2d" && global.document && typeof global.document.createElement === "function") {
        if (!this.__lib_canvas) {
          var c = global.document.createElement("canvas");
          c.width = this.__lib_width;
          c.height = this.__lib_height;
          this.__lib_canvas = c;
        }
        return this.__lib_canvas.getContext("2d", options);
      }
      return null;
    }
    convertToBlob() { return NativePromise.resolve(new Blob([], { type: "image/png" })); }
    transferToImageBitmap() {
      var w = this.width;
      var h = this.height;
      if (this.__lib_canvas) {
        var ctx = this.__lib_canvas.getContext("2d");
        if (ctx && typeof ctx.clearRect === "function") {
          ctx.clearRect(0, 0, w, h);
        }
      }
      return new ImageBitmap(w, h);
    }
  };
  var ClipboardItem = class ClipboardItem {
    constructor(items, options) {
      this.__lib_items = Object.assign({}, items);
      this.presentationStyle = (options && options.presentationStyle) || "unspecified";
    }
    get types() { return Object.keys(this.__lib_items); }
    getType(type) {
      if (!Object.prototype.hasOwnProperty.call(this.__lib_items, type)) {
        return NativePromise.reject(new DOMException("Type not found", "NotFoundError"));
      }
      return NativePromise.resolve(this.__lib_items[type]);
    }
  };
  var Highlight = class Highlight extends Set {
    constructor() {
      super();
      for (var i = 0; i < arguments.length; i++) this.add(arguments[i]);
      this.priority = 0;
      this.type = "highlight";
    }
  };
  if (global.CSS && global.CSS.highlights === undefined) {
    global.CSS.highlights = new Map();
  }
  var XPathResult = class XPathResult {
    constructor(nodes) {
      this.__lib_nodes = nodes || [];
      this.__lib_index = 0;
      this.resultType = 0;
      this.invalidIteratorState = false;
      this.snapshotLength = this.__lib_nodes.length;
      this.singleNodeValue = this.__lib_nodes[0] || null;
      this.numberValue = NaN;
      this.stringValue = this.singleNodeValue ? (this.singleNodeValue.textContent || "") : "";
      this.booleanValue = this.__lib_nodes.length > 0;
    }
    iterateNext() { return this.__lib_index < this.__lib_nodes.length ? this.__lib_nodes[this.__lib_index++] : null; }
    snapshotItem(i) { return this.__lib_nodes[i] || null; }
  };
  Object.assign(XPathResult, {
    ANY_TYPE: 0, NUMBER_TYPE: 1, STRING_TYPE: 2, BOOLEAN_TYPE: 3,
    UNORDERED_NODE_ITERATOR_TYPE: 4, ORDERED_NODE_ITERATOR_TYPE: 5,
    UNORDERED_NODE_SNAPSHOT_TYPE: 6, ORDERED_NODE_SNAPSHOT_TYPE: 7,
    ANY_UNORDERED_NODE_TYPE: 8, FIRST_ORDERED_NODE_TYPE: 9
  });
  var XPathEvaluator = class XPathEvaluator {
    createExpression(expression) {
      return { evaluate: function (node, type, result) { return new XPathEvaluator().evaluate(expression, node, null, type, result); } };
    }
    createNSResolver(node) { return node; }
    evaluate(expression, contextNode, resolver, type) {
      var res = new XPathResult([]);
      res.resultType = type || 0;
      return res;
    }
  };
  var makeAudioParam = function (initial) {
    return {
      value: initial,
      defaultValue: initial,
      minValue: -3.4028235e38,
      maxValue: 3.4028235e38,
      setValueAtTime: function (v) { this.value = Number(v); return this; },
      linearRampToValueAtTime: function (v) { this.value = Number(v); return this; },
      exponentialRampToValueAtTime: function (v) { this.value = Number(v); return this; },
      setTargetAtTime: function (v) { this.value = Number(v); return this; },
      setValueCurveAtTime: function () { return this; },
      cancelScheduledValues: function () { return this; },
      cancelAndHoldAtTime: function () { return this; }
    };
  };
  var makeAudioNode = function (ctx, extra) {
    return Object.assign(new EventTarget(), {
      context: ctx,
      numberOfInputs: 1,
      numberOfOutputs: 1,
      channelCount: 2,
      channelCountMode: "max",
      channelInterpretation: "speakers",
      connect: function (dest) { return dest; },
      disconnect: function () {}
    }, extra || {});
  };
  var AudioContext = class AudioContext extends EventTarget {
    constructor(options) {
      super();
      this.state = "suspended";
      this.sampleRate = (options && Number(options.sampleRate)) || 44100;
      this.currentTime = 0;
      this.baseLatency = 0;
      this.outputLatency = 0;
      this.destination = makeAudioNode(this, { maxChannelCount: 2 });
      this.listener = {};
      this.onstatechange = null;
    }
    createGain() { return makeAudioNode(this, { gain: makeAudioParam(1) }); }
    createOscillator() { return makeAudioNode(this, { type: "sine", frequency: makeAudioParam(440), detune: makeAudioParam(0), start: function () {}, stop: function () {} }); }
    createBufferSource() { return makeAudioNode(this, { buffer: null, loop: false, loopStart: 0, loopEnd: 0, playbackRate: makeAudioParam(1), detune: makeAudioParam(0), start: function () {}, stop: function () {} }); }
    createAnalyser() { return makeAudioNode(this, { fftSize: 2048, frequencyBinCount: 1024, minDecibels: -100, maxDecibels: -30, smoothingTimeConstant: 0.8, getByteFrequencyData: function () {}, getByteTimeDomainData: function () {}, getFloatFrequencyData: function () {}, getFloatTimeDomainData: function () {} }); }
    createBiquadFilter() { return makeAudioNode(this, { type: "lowpass", frequency: makeAudioParam(350), detune: makeAudioParam(0), Q: makeAudioParam(1), gain: makeAudioParam(0) }); }
    createDynamicsCompressor() { return makeAudioNode(this, { threshold: makeAudioParam(-24), knee: makeAudioParam(30), ratio: makeAudioParam(12), reduction: 0, attack: makeAudioParam(0.003), release: makeAudioParam(0.25) }); }
    createDelay(maxDelay) { return makeAudioNode(this, { delayTime: makeAudioParam(0), maxDelayTime: Number(maxDelay) || 1 }); }
    createStereoPanner() { return makeAudioNode(this, { pan: makeAudioParam(0) }); }
    createMediaElementSource() { return makeAudioNode(this); }
    createMediaStreamSource() { return makeAudioNode(this); }
    createMediaStreamDestination() { return makeAudioNode(this, { stream: null }); }
    createBuffer(channels, length, sampleRate) {
      var ch = Math.max(1, Number(channels) || 1);
      var len = Math.max(0, Number(length) || 0);
      var rate = Number(sampleRate) || this.sampleRate;
      return { numberOfChannels: ch, length: len, sampleRate: rate, duration: rate > 0 ? len / rate : 0, getChannelData: function () { return new Float32Array(Math.min(len, 65536)); }, copyFromChannel: function () {}, copyToChannel: function () {} };
    }
    decodeAudioData(data, onSuccess, onError) {
      var buf = this.createBuffer(1, 0, this.sampleRate);
      if (typeof onSuccess === "function") later(function () { onSuccess(buf); });
      return NativePromise.resolve(buf);
    }
    resume() { this.state = "running"; return NativePromise.resolve(); }
    suspend() { this.state = "suspended"; return NativePromise.resolve(); }
    close() { this.state = "closed"; return NativePromise.resolve(); }
  };
  var OfflineAudioContext = class OfflineAudioContext extends AudioContext {
    constructor(channels, length, sampleRate) {
      super(typeof channels === "object" && channels !== null ? channels : { sampleRate: sampleRate });
      this.length = typeof channels === "object" && channels !== null ? Number(channels.length) || 0 : Number(length) || 0;
    }
    startRendering() { return NativePromise.resolve(this.createBuffer(1, this.length, this.sampleRate)); }
  };
  expose({
    TaskController: TaskController,
    SpeechSynthesisUtterance: SpeechSynthesisUtterance,
    ImageBitmap: ImageBitmap,
    OffscreenCanvas: OffscreenCanvas,
    ClipboardItem: ClipboardItem,
    Highlight: Highlight,
    XPathResult: XPathResult,
    XPathEvaluator: XPathEvaluator,
    AudioContext: AudioContext,
    webkitAudioContext: AudioContext,
    OfflineAudioContext: OfflineAudioContext
  });
  if (global.Document && global.Document.prototype && !global.Document.prototype.evaluate) {
    global.Document.prototype.evaluate = function evaluate(expr, ctx, res, type, result) {
      return new XPathEvaluator().evaluate(expr, ctx, res, type, result);
    };
  }
  // Lumen records and decodes no media: no type is supported.
  var noMediaType = { isTypeSupported(type) { return false; } };
  missing(MediaRecorder, noMediaType);
  missing(MediaSource, noMediaType);
  missing(performance, {
    navigation: { type: 0, redirectCount: 0 },
    clearResourceTimings() {}, setResourceTimingBufferSize() {},
    toJSON() { return { timeOrigin: this.timeOrigin, timing: this.timing, navigation: this.navigation }; }
  });
  var never = function () { return new NativePromise(function () {}); };
  var refused = function (name) {
    return function () { return NativePromise.reject(new DOMException("The request is not allowed", name || "NotAllowedError")); };
  };
  var plain = function (members) { return Object.assign(new EventTarget(), members); };
  missing(navigator, {
    clipboard: plain({ readText: refused(), writeText: refused(), read: refused(), write: refused() }),
    permissions: { query(what) { return NativePromise.resolve(plain({ name: what && what.name, state: "denied", onchange: null })); } },
    mediaDevices: plain({ enumerateDevices() { return NativePromise.resolve([]); }, getUserMedia: refused(), getDisplayMedia: refused(), getSupportedConstraints() { return {}; } }),
    storage: {
      estimate() { return NativePromise.resolve({ quota: 0, usage: 0 }); },
      persist() { return NativePromise.resolve(false); }, persisted() { return NativePromise.resolve(false); },
      getDirectory: refused("SecurityError")
    },
    geolocation: {
      getCurrentPosition(_, fail) { if (fail) later(function () { fail({ code: 1, message: "User denied Geolocation", PERMISSION_DENIED: 1, POSITION_UNAVAILABLE: 2, TIMEOUT: 3 }); }); },
      watchPosition(_, fail) { this.getCurrentPosition(_, fail); return 0; }, clearWatch() {}
    },
    credentials: { get() { return NativePromise.resolve(null); }, store: refused(), create: refused(), preventSilentAccess() { return NativePromise.resolve(); } },
    locks: {
      request(name, options, callback) { return NativePromise.resolve((callback || options)({ name: name, mode: "exclusive" })); },
      query() { return NativePromise.resolve({ held: [], pending: [] }); }
    },
    userActivation: { hasBeenActive: false, isActive: false },
    connection: plain({ effectiveType: "4g", type: "wifi", downlink: 10, rtt: 50, saveData: false, onchange: null }),
    requestMediaKeySystemAccess: refused("NotSupportedError"),
    registerProtocolHandler() {}
  });
  Object.setPrototypeOf(navigator, Navigator.prototype);
  // The page is drawn into the window only, so the screen is the size of the window.
  var screen = plain({ availLeft: 0, availTop: 0, colorDepth: 24, pixelDepth: 24, onchange: null });
  ["width", "availWidth"].forEach(function (name) { Object.defineProperty(screen, name, { get() { return global.innerWidth; }, enumerable: true, configurable: true }); });
  ["height", "availHeight"].forEach(function (name) { Object.defineProperty(screen, name, { get() { return global.innerHeight; }, enumerable: true, configurable: true }); });
  global.screen = screen;
  missing(screen, {
    orientation: plain({ type: "landscape-primary", angle: 0, onchange: null, lock: refused("NotSupportedError"), unlock() {} }),
    isExtended: false
  });
  var bar = { visible: true };
  missing(global, {
    length: 0, name: "", status: "", closed: false, external: {}, crossOriginIsolated: false, event: undefined,
    locationbar: bar, menubar: bar, personalbar: bar, scrollbars: bar, statusbar: bar, toolbar: bar,
    scrollX: 0, scrollY: 0, pageXOffset: 0, pageYOffset: 0, screenX: 0, screenY: 0, screenLeft: 0, screenTop: 0,
    clientInformation: navigator,
    moveBy() {}, resizeBy() {}, captureEvents() {}, releaseEvents() {}, find() { return false; },
    createImageBitmap: refused("InvalidStateError"),
    cookieStore: plain({
      getAll() { return NativePromise.resolve(document.cookie.split("; ").filter(Boolean).map(function (pair) { var at = pair.indexOf("="); return { name: pair.slice(0, at), value: pair.slice(at + 1) }; })); },
      get(name) { return this.getAll().then(function (all) { return all.find(function (c) { return c.name === (name.name || name); }) || null; }); },
      set(name, value) { document.cookie = typeof name === "object" ? name.name + "=" + name.value : name + "=" + value; return NativePromise.resolve(); },
      delete(name) { document.cookie = (name.name || name) + "=; max-age=0"; return NativePromise.resolve(); }
    }),
    visualViewport: plain({
      get width() { return global.innerWidth; }, get height() { return global.innerHeight; },
      scale: 1, offsetLeft: 0, offsetTop: 0, pageLeft: 0, pageTop: 0, onresize: null, onscroll: null
    }),
    scheduler: {
      postTask(callback, options) { return new NativePromise(function (resolve, reject) { setTimeout(function () { try { resolve(callback()); } catch (e) { reject(e); } }, options && options.delay || 0); }); },
      yield() { return new NativePromise(function (resolve) { setTimeout(resolve, 0); }); }
    }
  });
  missing(history, { scrollRestoration: "auto" });

  // ---- Geometry ------------------------------------------------------------------------
  var DOMRectReadOnly = class DOMRectReadOnly {
    constructor(x, y, width, height) { this.x = x || 0; this.y = y || 0; this.width = width || 0; this.height = height || 0; }
    get left() { return Math.min(this.x, this.x + this.width); }
    get right() { return Math.max(this.x, this.x + this.width); }
    get top() { return Math.min(this.y, this.y + this.height); }
    get bottom() { return Math.max(this.y, this.y + this.height); }
    toJSON() { return { x: this.x, y: this.y, width: this.width, height: this.height, top: this.top, right: this.right, bottom: this.bottom, left: this.left }; }
    static fromRect(r) { r = r || {}; return new this(r.x, r.y, r.width, r.height); }
  };
  var DOMPointReadOnly = class DOMPointReadOnly {
    constructor(x, y, z, w) { this.x = x || 0; this.y = y || 0; this.z = z || 0; this.w = w === undefined ? 1 : w; }
    matrixTransform(m) { return new DOMPoint(m.a * this.x + m.c * this.y + m.e, m.b * this.x + m.d * this.y + m.f); }
    toJSON() { return { x: this.x, y: this.y, z: this.z, w: this.w }; }
    static fromPoint(p) { p = p || {}; return new this(p.x, p.y, p.z, p.w); }
  };
  var DOMPoint = class DOMPoint extends DOMPointReadOnly {};
  var DOMMatrixReadOnly = class DOMMatrixReadOnly {
    constructor(init) {
      var values = [1, 0, 0, 1, 0, 0];
      if (typeof init === "string") {
        var found = /matrix\(([^)]+)\)/.exec(init);
        if (found) values = found[1].split(",").map(Number);
      } else if (init && init.length === 6) values = Array.from(init);
      else if (init && init.length === 16) values = [init[0], init[1], init[4], init[5], init[12], init[13]];
      [this.a, this.b, this.c, this.d, this.e, this.f] = values;
    }
    get m11() { return this.a; } get m12() { return this.b; } get m21() { return this.c; }
    get m22() { return this.d; } get m41() { return this.e; } get m42() { return this.f; }
    get m33() { return 1; } get m44() { return 1; }
    get is2D() { return true; }
    get isIdentity() { return this.a === 1 && !this.b && !this.c && this.d === 1 && !this.e && !this.f; }
    multiply(o) {
      return new DOMMatrix([
        this.a * o.a + this.c * o.b, this.b * o.a + this.d * o.b, this.a * o.c + this.c * o.d,
        this.b * o.c + this.d * o.d, this.a * o.e + this.c * o.f + this.e, this.b * o.e + this.d * o.f + this.f
      ]);
    }
    translate(x, y) { return this.multiply(new DOMMatrix([1, 0, 0, 1, x || 0, y || 0])); }
    scale(x, y) { x = x === undefined ? 1 : x; return this.multiply(new DOMMatrix([x, 0, 0, y === undefined ? x : y, 0, 0])); }
    rotate(angle) { var r = (angle || 0) * Math.PI / 180, c = Math.cos(r), s = Math.sin(r); return this.multiply(new DOMMatrix([c, s, -s, c, 0, 0])); }
    inverse() {
      var det = this.a * this.d - this.b * this.c;
      return new DOMMatrix([this.d / det, -this.b / det, -this.c / det, this.a / det, (this.c * this.f - this.d * this.e) / det, (this.b * this.e - this.a * this.f) / det]);
    }
    transformPoint(p) { return new DOMPoint(p.x, p.y).matrixTransform(this); }
    toString() { return "matrix(" + [this.a, this.b, this.c, this.d, this.e, this.f].join(", ") + ")"; }
  };
  var DOMMatrix = class DOMMatrix extends DOMMatrixReadOnly {};
  expose({
    DOMRectReadOnly: DOMRectReadOnly, DOMRect: class DOMRect extends DOMRectReadOnly {},
    DOMPointReadOnly: DOMPointReadOnly, DOMPoint: DOMPoint,
    DOMMatrixReadOnly: DOMMatrixReadOnly, DOMMatrix: DOMMatrix, WebKitCSSMatrix: DOMMatrix,
    ImageData: class ImageData {
      constructor(data, width, height) {
        if (typeof data === "number") { height = width; width = data; data = new Uint8ClampedArray(width * height * 4); }
        this.data = data; this.width = width; this.height = height === undefined ? data.length / 4 / width : height; this.colorSpace = "srgb";
      }
    },
    // Paths are recorded; filling them draws nothing yet.
    Path2D: class Path2D {
      constructor(from) { this.__lib_steps = from && from.__lib_steps ? from.__lib_steps.slice() : []; }
      addPath(other) { this.__lib_steps.push(...other.__lib_steps); }
    }
  });
  "moveTo lineTo closePath rect arc arcTo ellipse quadraticCurveTo bezierCurveTo roundRect".split(" ").forEach(function (step) {
    hidden(Path2D.prototype, { [step](...args) { this.__lib_steps.push([step, args]); } });
  });
})(globalThis);
