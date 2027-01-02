// Documents besides the one of the page: `DOMParser` and `DOMImplementation`. Their trees are made
// of detached nodes of the page's document, which never run scripts or load anything.
(function (global) {
  "use strict";
  var page = global.document;
  // Elements of the document of template contents are not upgraded. Created lazily so
  // large pages near the DOM node limit never fail prelude initialization.
  var inertDoc = null;
  var getInert = function () { return inertDoc || (inertDoc = page.createElement("template").content.ownerDocument); };
  var HEAD_TAGS = /^(BASE|LINK|META|NOSCRIPT|SCRIPT|STYLE|TEMPLATE|TITLE)$/;
  var define = function (target, members) {
    Reflect.ownKeys(members).forEach(function (name) {
      var held = Object.getOwnPropertyDescriptor(members, name);
      held.enumerable = false;
      held.configurable = true;
      Object.defineProperty(target, name, held);
    });
  };

  var made = Object.create(global.Document.prototype);
  var childTagged = function (root, tag) {
    return Array.from(root ? root.children : []).find(function (child) { return child.tagName === tag; }) || null;
  };
  define(made, {
    get documentElement() { return this.__lib_holder.firstElementChild; },
    get head() { return childTagged(this.documentElement, "HEAD"); },
    get body() { return childTagged(this.documentElement, "BODY"); },
    set body(next) { var old = this.body; if (old) old.replaceWith(next); else this.documentElement.appendChild(next); },
    get title() {
      var held = this.querySelector("title");
      return held ? held.textContent.trim().replace(/\s+/g, " ") : "";
    },
    set title(text) {
      var held = this.querySelector("title");
      if (!held) {
        if (!this.head) return;
        held = this.head.appendChild(this.createElement("title"));
      }
      held.textContent = String(text);
    },
    get nodeType() { return 9; },
    get nodeName() { return "#document"; },
    get ownerDocument() { return null; },
    get parentNode() { return null; },
    get defaultView() { return null; },
    get location() { return null; },
    get cookie() { return ""; },
    set cookie(_) {},
    get readyState() { return "complete"; },
    get contentType() { return this.__lib_type; },
    get compatMode() { return "CSS1Compat"; },
    get characterSet() { return "UTF-8"; },
    get URL() { return page.URL; },
    get documentURI() { return page.URL; },
    get baseURI() { return page.baseURI; },
    get implementation() { return page.implementation; },
    get activeElement() { return this.body; },
    get childNodes() { return this.__lib_holder.childNodes; },
    get children() { return this.__lib_holder.children; },
    get childElementCount() { return this.__lib_holder.childElementCount; },
    get firstChild() { return this.__lib_holder.firstChild; },
    get lastChild() { return this.__lib_holder.lastChild; },
    get firstElementChild() { return this.__lib_holder.firstElementChild; },
    get lastElementChild() { return this.__lib_holder.lastElementChild; },
    hasChildNodes: function () { return this.__lib_holder.hasChildNodes(); },
    contains: function (node) { return node === this || this.__lib_holder.contains(node); },
    appendChild: function (node) { return this.__lib_holder.appendChild(node); },
    insertBefore: function (node, next) { return this.__lib_holder.insertBefore(node, next); },
    removeChild: function (node) { return this.__lib_holder.removeChild(node); },
    replaceChild: function (node, old) { return this.__lib_holder.replaceChild(node, old); },
    append: function () { this.__lib_holder.append.apply(this.__lib_holder, arguments); },
    querySelector: function (selector) { return this.__lib_holder.querySelector(selector); },
    querySelectorAll: function (selector) { return this.__lib_holder.querySelectorAll(selector); },
    getElementById: function (id) {
      return Array.from(this.__lib_holder.querySelectorAll("[id]")).find(function (held) { return held.id === String(id); }) || null;
    },
    getElementsByTagName: function (name) {
      var wanted = String(name).toLowerCase(), all = Array.from(this.__lib_holder.querySelectorAll("*"));
      return wanted === "*" ? all : all.filter(function (held) { return held.tagName.toLowerCase() === wanted; });
    },
    getElementsByTagNameNS: function (_, name) { return this.getElementsByTagName(name); },
    getElementsByClassName: function (names) {
      var wanted = String(names).split(/\s+/).filter(Boolean);
      return Array.from(this.__lib_holder.querySelectorAll("[class]")).filter(function (held) {
        return wanted.every(function (name) { return held.classList.contains(name); });
      });
    },
    getElementsByName: function (name) {
      return Array.from(this.__lib_holder.querySelectorAll("[name]")).filter(function (held) { return held.getAttribute("name") === String(name); });
    },
    createElement: function (name) { return getInert().createElement(name); },
    createElementNS: function (namespace, name) { return page.createElementNS(namespace, name); },
    createTextNode: function (text) { return page.createTextNode(text); },
    createComment: function (text) { return page.createComment(text); },
    createDocumentFragment: function () { return page.createDocumentFragment(); },
    createEvent: function (type) { return page.createEvent(type); },
    createRange: function () { return page.createRange(); },
    createTreeWalker: function (root, show, filter) { return page.createTreeWalker(root === this ? this.__lib_holder : root, show, filter); },
    createNodeIterator: function (root, show, filter) { return page.createNodeIterator(root === this ? this.__lib_holder : root, show, filter); },
    importNode: function (node, deep) { return page.importNode(node, deep); },
    adoptNode: function (node) { return page.adoptNode(node); },
    // Nothing happens in these documents, so nothing is ever heard.
    addEventListener: function () {},
    removeEventListener: function () {},
    dispatchEvent: function () { return true; },
    open: function () { this.__lib_written = ""; return this; },
    write: function () {
      this.__lib_written = (this.__lib_written || "") + Array.prototype.join.call(arguments, "");
      var next = html(this.__lib_written), holder = this.__lib_holder;
      holder.replaceChildren.apply(holder, Array.from(next.childNodes));
    },
    writeln: function () { this.write(Array.prototype.join.call(arguments, "") + "\n"); },
    close: function () { this.__lib_written = ""; },
    cloneNode: function (deep) {
      var copy = begin(this.__lib_type);
      if (deep) Array.from(this.childNodes).forEach(function (node) { copy.appendChild(node.cloneNode(true)); });
      return copy;
    }
  });

  var begin = function (type) {
    var result = Object.create(made);
    result.__lib_holder = page.createDocumentFragment();
    result.__lib_type = type;
    return result;
  };
  var attributes = function (from, source, tag) {
    var start = new RegExp("<" + tag + "(\\s[^>]*)>", "i").exec(source);
    if (!start) return;
    var held = getInert().createElement("div");
    held.innerHTML = "<i" + start[1] + "></i>";
    Array.from(held.firstElementChild.attributes).forEach(function (attribute) { from.setAttribute(attribute.name, attribute.value); });
  };
  var html = function (source) {
    var inert = getInert();
    var result = begin("text/html"), root = inert.createElement("html");
    var head = inert.createElement("head"), body = inert.createElement("body"), parsed = inert.createElement("div");
    result.appendChild(root);
    root.appendChild(head);
    root.appendChild(body);
    parsed.innerHTML = source;
    var inHead = !/<body[\s>]/i.test(source.slice(0, source.search(/<\/head|<body|$/i) + 5)) || /<head[\s>]/i.test(source);
    Array.from(parsed.childNodes).forEach(function (node) {
      var isBlank = node.nodeType === 8 || (node.nodeType === 3 && !node.data.trim());
      inHead = inHead && (isBlank || (node.nodeType === 1 && HEAD_TAGS.test(node.tagName)));
      (inHead ? head : body).appendChild(node);
    });
    attributes(root, source, "html");
    attributes(body, source, "body");
    return result;
  };

  var ENTITIES = { lt: "<", gt: ">", amp: "&", quot: '"', apos: "'" };
  var plain = function (text) {
    return text.replace(/&(#x[0-9a-f]+|#\d+|\w+);/gi, function (whole, name) {
      if (name[0] !== "#") return Object.hasOwn(ENTITIES, name) ? ENTITIES[name] : whole;
      var code = /^#x/i.test(name) ? parseInt(name.slice(2), 16) : parseInt(name.slice(1), 10);
      return code <= 0x10ffff ? String.fromCodePoint(code) : whole;
    });
  };
  // Reads well-formed XML; anything else gives the `parsererror` document pages look for.
  var xml = function (source, type) {
    var result = begin(type), open = [], failure = null;
    var here = function () { return open.length ? open[open.length - 1] : result; };
    var token = /<!--([\s\S]*?)-->|<!\[CDATA\[([\s\S]*?)\]\]>|<\?[\s\S]*?\?>|<!DOCTYPE[^>\[]*(?:\[[\s\S]*?\]\s*)?>|<\/\s*([^\s>]+)\s*>|<([^\s\/>]+)((?:[^>"']|"[^"]*"|'[^']*')*?)(\/?)>|([^<]+)/gy;
    var found, end = 0;
    while (!failure && (found = token.exec(source))) {
      end = token.lastIndex;
      if (found[1] !== undefined) here().appendChild(page.createComment(found[1]));
      else if (found[2] !== undefined) here().appendChild(page.createTextNode(found[2]));
      else if (found[3] !== undefined) {
        var closed = open.pop();
        if (!closed || closed.__lib_name !== found[3]) failure = "Opening and ending tag mismatch: " + found[3];
      } else if (found[4] !== undefined) {
        if (!open.length && result.documentElement) { failure = "Extra content at the end of the document"; break; }
        var namespace = /\sxmlns\s*=\s*["']([^"']*)/.exec(found[5]);
        var parent = here(), node = page.createElementNS(namespace ? namespace[1] : parent.namespaceURI || null, found[4]);
        node.__lib_name = found[4];
        found[5].replace(/([^\s=]+)\s*=\s*(?:"([^"]*)"|'([^']*)')/g, function (_, name, double, single) {
          node.setAttribute(name, plain(double === undefined ? single : double));
        });
        parent.appendChild(node);
        if (!found[6]) open.push(node);
      } else if (found[7] !== undefined) {
        if (open.length) here().appendChild(page.createTextNode(plain(found[7])));
        else if (found[7].trim()) failure = "Document is empty";
      }
    }
    if (!failure && (open.length || end < source.length)) failure = "Premature end of data";
    if (!failure && !result.documentElement) failure = "Document is empty";
    if (failure) {
      result = begin(type);
      result.appendChild(page.createElementNS("http://www.mozilla.org/newlayout/xml/parsererror.xml", "parsererror")).textContent = failure;
    }
    return result;
  };

  var DOMParser = class DOMParser {
    parseFromString(source, type) {
      source = String(source);
      switch (String(type)) {
        case "text/html": return html(source);
        case "text/xml": case "application/xml": case "application/xhtml+xml": case "image/svg+xml": return xml(source.trim(), String(type));
        default: throw new TypeError("Failed to execute 'parseFromString' on 'DOMParser': '" + type + "' is not a supported type");
      }
    }
  };
  define(global, { DOMParser: DOMParser });
  define(global.DOMImplementation.prototype, {
    createHTMLDocument: function createHTMLDocument(title) {
      var result = html("");
      if (title !== undefined) result.title = title;
      return result;
    },
    createDocument: function createDocument(namespace, name) {
      var result = begin("application/xml");
      if (name) result.appendChild(page.createElementNS(namespace, name));
      return result;
    },
    hasFeature: function hasFeature() { return true; }
  });

  // ---- Frames --------------------------------------------------------------------------------
  // Lumen does not load documents into frames. A frame without an address has the empty document
  // pages write to or take untouched built-ins from; the window of any other frame only takes
  // messages, like one of another origin.
  var frames = new WeakMap();
  var nothing = function () {};
  var frameOf = function (element) {
    var address = element.getAttribute("src") || "", blank = !address || /^(about:|javascript:)/i.test(address);
    var held = frames.get(element);
    if (held && held.blank === blank) return held;
    var inner = blank ? html("") : null, view;
    var members = {
      frameElement: blank ? element : null, parent: global, top: global.top, opener: null, length: 0, closed: false,
      postMessage: nothing, focus: nothing, blur: nothing, close: nothing,
      addEventListener: nothing, removeEventListener: nothing, dispatchEvent: function () { return true; }
    };
    if (blank) {
      members.document = inner;
      // A blank frame has its own Navigator. Do not expose parent expandos or
      // copy this object into the restricted view of another origin.
      members.navigator = Object.create(global.Navigator.prototype);
      ["userAgent", "appName", "appVersion", "platform", "language", "onLine",
       "cookieEnabled", "hardwareConcurrency", "maxTouchPoints", "vendor"].forEach(function (key) {
        if (key in global.navigator) members.navigator[key] = global.navigator[key];
      });
      if (global.navigator.languages) members.navigator.languages = Array.from(global.navigator.languages);
      members.name = element.getAttribute("name") || "";
      members.location = { href: "about:blank", protocol: "about:", host: "", hostname: "", pathname: "blank", search: "", hash: "", origin: "null", reload: nothing, replace: nothing, assign: nothing, toString: function () { return "about:blank"; } };
    }
    var crossOriginSafe = {
      window: true, self: true, globalThis: true, frames: true,
      parent: true, top: true, opener: true, length: true, closed: true,
      location: true, postMessage: true, focus: true, blur: true, close: true,
      then: true, toString: true, valueOf: true
    };
    view = new Proxy(members, {
      get: function (own, name) {
        if (name === "window" || name === "self" || name === "globalThis" || name === "frames") return view;
        if (!blank) {
          if (typeof name === "symbol" || crossOriginSafe[name]) {
            return name in own ? own[name] : undefined;
          }
          throw new DOMException("Blocked a frame from accessing a cross-origin frame.", "SecurityError");
        }
        if (name in own) return own[name];
        return typeof global[name] === "function" || name === "Math" || name === "JSON" ? global[name] : undefined;
      },
      has: function (own, name) {
        if (!blank) return typeof name !== "symbol" && !!crossOriginSafe[name] && name in own;
        return name in own || typeof global[name] === "function";
      }
    });
    if (inner) Object.defineProperty(inner, "defaultView", { value: view, configurable: true });
    held = { blank: blank, document: inner, view: view };
    frames.set(element, held);
    return held;
  };
  define(global.HTMLIFrameElement.prototype, {
    get contentWindow() { return this.isConnected ? frameOf(this).view : null; },
    get contentDocument() { return this.isConnected ? frameOf(this).document : null; },
    getSVGDocument: function getSVGDocument() { return null; }
  });
})(globalThis);
