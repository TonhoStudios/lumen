// Script-created drag data. Files here are File objects supplied by the page.
(function (global) {
  "use strict";
  var token = {}, state = Symbol("transfer data"), filesKey = Symbol("transfer files"), File = global.File;
  function format(name) {
    name = String(name).toLowerCase();
    return name === "text" ? "text/plain" : name === "url" ? "text/uri-list" : name;
  }
  function init(list, key) {
    if (key !== token) throw new TypeError("Illegal constructor");
    list[state] = [];
  }
  // Indexed properties follow the live list, including when a preceding item is removed.
  function append(list, value) {
    var entries = list[state], index = entries.length;
    entries.push(value);
    Object.defineProperty(list, index, {
      get: function () { return entries[index]; }, enumerable: true, configurable: true
    });
  }
  function truncate(list, length) {
    var entries = list[state];
    while (entries.length > length) {
      entries.pop();
      delete list[entries.length];
    }
  }
  var FileList = class FileList {
    constructor(key) { init(this, key); }
    get length() { return this[state].length; }
    item(index) { return this[state][index >>> 0] || null; }
    [Symbol.iterator]() { return this[state][Symbol.iterator](); }
  };
  var DataTransferItem = class DataTransferItem {
    constructor(key, kind, type, value) {
      if (key !== token) throw new TypeError("Illegal constructor");
      this[state] = {kind: kind, type: type, value: value};
    }
    get kind() { var item = this[state]; return item ? item.kind : ""; }
    get type() { var item = this[state]; return item ? item.type : ""; }
    getAsFile() { return this.kind === "file" ? this[state].value : null; }
    getAsString(callback) {
      if (callback == null || this.kind !== "string") return;
      if (typeof callback !== "function") throw new TypeError("Expected a callback");
      var text = this[state].value;
      setTimeout(function () { callback(text); }, 0);
    }
  };
  // Compact both lists in one pass. clearData() only removes text formats.
  function removeWhere(list, remove) {
    var entries = list[state], files = list[filesKey], kept = 0, count = 0;
    for (var i = 0; i < entries.length; i++) {
      var item = entries[i];
      if (remove(item, i)) {
        delete item[state];
      } else {
        entries[kept++] = item;
        if (item.kind === "file") files[state][count++] = item.getAsFile();
      }
    }
    truncate(list, kept);
    truncate(files, count);
  }
  function findText(list, type) {
    return list[state].find(function (item) { return item.kind === "string" && item.type === type; });
  }
  var DataTransferItemList = class DataTransferItemList {
    constructor(key) { init(this, key); this[filesKey] = new FileList(key); }
    get length() { return this[state].length; }
    [Symbol.iterator]() { return this[state][Symbol.iterator](); }
    add(value, type) {
      var item;
      if (arguments.length === 1 && value instanceof File) {
        item = new DataTransferItem(token, "file", value.type, value);
        append(this[filesKey], value);
      } else {
        if (arguments.length < 2) throw new TypeError("Expected a File or text and a type");
        type = String(type).toLowerCase();
        if (findText(this, type)) throw new DOMException("Duplicate text format", "NotSupportedError");
        item = new DataTransferItem(token, "string", type, String(value));
      }
      append(this, item);
      return item;
    }
    remove(index) {
      index = index >>> 0;
      if (index < this.length) removeWhere(this, function (_, i) { return i === index; });
    }
    clear() { removeWhere(this, function () { return true; }); }
  };
  var DataTransfer = class DataTransfer {
    constructor() {
      this.dropEffect = "none";
      this.effectAllowed = "none";
      this[state] = new DataTransferItemList(token);
    }
    get items() { return this[state]; }
    get files() { return this.items[filesKey]; }
    get types() {
      var types = [];
      this.items[state].forEach(function (item) { if (item.kind === "string") types.push(item.type); });
      if (this.files.length) types.push("Files");
      return types;
    }
    getData(type) {
      var name = String(type).toLowerCase(), item = findText(this.items, format(name));
      if (!item) return "";
      var value = item[state].value;
      if (name !== "url") return value;
      return value.split(/\r\n?|\n/).find(function (line) { return line && line[0] !== "#"; }) || "";
    }
    setData(type, value) {
      var name = format(type), text = String(value), item = findText(this.items, name);
      if (item) item[state].value = text;
      else this.items.add(text, name);
    }
    clearData(type) {
      var name = type === undefined ? null : format(type);
      removeWhere(this.items, function (item) { return item.kind === "string" && (name === null || item.type === name); });
    }
    setDragImage() {}
  };
  var types = {DataTransfer: DataTransfer, DataTransferItem: DataTransferItem, DataTransferItemList: DataTransferItemList, FileList: FileList};
  Object.keys(types).forEach(function (name) {
    Object.defineProperty(global, name, { value: types[name], writable: true, configurable: true });
    Object.defineProperty(types[name].prototype, Symbol.toStringTag, { value: name, configurable: true });
  });
})(globalThis);
