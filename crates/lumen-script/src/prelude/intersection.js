// Sample geometry once per changed frame. The script context owns the dirty
// flag so that observing a stationary element does not keep the window busy.
(function (global) {
  "use strict";
  var host = global.__lib_host, active = new Set(), schedule = global.setTimeout;
  var Rect = global.DOMRectReadOnly, entryPrototype = global.IntersectionObserverEntry.prototype;
  var state = Symbol("intersection state");
  function margins(text) {
    var parts = String(text).trim().split(/\s+/);
    if (parts.length > 4 || parts.some(function (part) {
      return !/^[+-]?(?:\d+(?:\.\d+)?|\.\d+)(?:px|%)$/i.test(part) || !Number.isFinite(parseFloat(part));
    })) throw new DOMException("Invalid rootMargin", "SyntaxError");
    return [parts[0], parts[1] || parts[0], parts[2] || parts[0], parts[3] || parts[1] || parts[0]];
  }
  function viewport(data, x, y) {
    var r = data.root && data.root !== document ? bounds(data.root, x, y) :
      new Rect(0, 0, global.innerWidth, global.innerHeight);
    var m = data.margins.map(function (v) {
      return parseFloat(v) * (v.endsWith("%") ? r.width / 100 : 1);
    });
    return new Rect(r.x - m[3], r.y - m[0], Math.max(0, r.width + m[1] + m[3]), Math.max(0, r.height + m[0] + m[2]));
  }
  function bounds(node, x, y) {
    var r = node.getBoundingClientRect();
    return new Rect(r.left - x, r.top - y, r.width, r.height);
  }
  function sample(observer, x, y, time) {
    var data = observer[state], root = viewport(data, x, y);
    data.targets.forEach(function (previous, target) {
      var box = bounds(target, x, y);
      var left = Math.max(root.left, box.left), right = Math.min(root.right, box.right);
      var top = Math.max(root.top, box.top), bottom = Math.min(root.bottom, box.bottom);
      var hit = left <= right && top <= bottom && host.request("hasLayoutBox", target) &&
        (!data.root || data.root === document || (data.root !== target && data.root.contains(target) && host.request("hasLayoutBox", data.root)));
      var area = box.width * box.height;
      var ratio = !hit ? 0 : area === 0 ? 1 : Math.min(1, (right - left) * (bottom - top) / area);
      var bucket = 0;
      while (bucket < data.thresholds.length && ratio >= data.thresholds[bucket]) bucket++;
      var current = hit ? bucket : -1;
      if (previous === current) return;
      data.targets.set(target, current);
      var entry = Object.create(entryPrototype);
      entry.__lib_time = time;
      entry.__lib_target = target;
      entry.__lib_rootBounds = root;
      entry.__lib_boundingClientRect = box;
      entry.__lib_intersectionRect = hit ? new Rect(left, top, right - left, bottom - top) : new Rect();
      entry.__lib_intersectionRatio = ratio;
      entry.__lib_isIntersecting = hit;
      data.records.push(entry);
    });
    if (!data.queued && data.records.length) {
      schedule(function () {
        data.queued = false;
        var records = observer.takeRecords();
        if (records.length) data.callback.call(observer, records, observer);
      }, 0);
      data.queued = true;
    }
  }
  host.sampleIntersections = function (x, y, time) {
    active.forEach(function (observer) { sample(observer, x, y, time); });
  };
  function element(target) {
    if (!target || target.nodeType !== 1 || !(target instanceof Element)) throw new TypeError("Expected an Element");
  }
  class IntersectionObserver {
    constructor(callback, options) {
      if (typeof callback !== "function") throw new TypeError("IntersectionObserver callback must be a function");
      options = options || {};
      var root = options.root == null ? null : options.root;
      if (root !== null && root !== document) element(root);
      var t = options.threshold;
      var values = Array.isArray(t) ? t.map(function (v) { return Number(v); }) : [t === undefined ? 0 : Number(t)];
      if (!values.length) values.push(0);
      if (values.some(function (v) { return !Number.isFinite(v) || v < 0 || v > 1; })) throw new RangeError("Invalid intersection threshold");
      values.sort(function (a, b) { return a - b; });
      this[state] = {callback: callback, root: root, thresholds: values,
        margins: margins(options.rootMargin === undefined ? "0px" : options.rootMargin),
        targets: new Map(), records: [], queued: false};
    }
    get root() { return this[state].root; }
    get rootMargin() { return this[state].margins.join(" "); }
    get thresholds() { return this[state].thresholds.slice(); }
    observe(target) {
      element(target);
      var data = this[state];
      if (data.targets.has(target)) return;
      if (!host.request("observeViewport", active.size + (data.targets.size ? 0 : 1))) {
        throw new RangeError("Too many active intersection observers");
      }
      data.targets.set(target, null);
      active.add(this);
    }
    unobserve(target) {
      element(target);
      var data = this[state];
      data.targets.delete(target);
      if (!data.targets.size) this.disconnect();
    }
    disconnect() {
      this[state].targets.clear();
      active.delete(this);
      if (!active.size) host.request("observeViewport", 0);
    }
    takeRecords() {
      var data = this[state], records = data.records;
      data.records = [];
      return records;
    }
  }
  Object.defineProperty(global, "IntersectionObserver", {value: IntersectionObserver, configurable: true, writable: true});
})(globalThis);
