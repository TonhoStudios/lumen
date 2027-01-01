// Properties and methods of nodes that follow from attributes and tree structure alone.
(function (global) {
  "use strict";
  var host = global.__lib_host, MouseEvent = host.MouseEvent, NativePromise = Promise;
  var hidden = function (target, members) {
    Reflect.ownKeys(members).forEach(function (name) {
      var held = Object.getOwnPropertyDescriptor(members, name);
      held.enumerable = false;
      held.configurable = true;
      if ("value" in held) held.writable = true;
      Object.defineProperty(target, name, held);
    });
  };
  var accessor = function (type, name, get, set) {
    Object.defineProperty(type.prototype, name, { configurable: true, enumerable: true, get: get, set: set });
  };
  var each = function (list, run) { list.split(" ").forEach(run); };
  var types = function (names) { return names.split(" ").map(function (name) { return global["HTML" + name + "Element"]; }); };
  // `name` or `name:attribute` for properties whose attribute is spelled differently.
  var reflect = function (owners, list, make) {
    each(list, function (entry) {
      var at = entry.split(":"), name = at[0], attribute = at[1] || name.toLowerCase();
      var pair = make(attribute);
      owners.forEach(function (type) { accessor(type, name, pair[0], pair[1]); });
    });
  };
  var text = function (attribute) {
    return [
      function () { var held = this.getAttribute(attribute); return held === null ? "" : held; },
      function (value) { this.setAttribute(attribute, String(value)); }
    ];
  };
  var nullable = function (attribute) {
    return [
      function () { return this.getAttribute(attribute); },
      function (value) { if (value === null || value === undefined) this.removeAttribute(attribute); else this.setAttribute(attribute, String(value)); }
    ];
  };
  var flag = function (attribute) {
    return [
      function () { return this.hasAttribute(attribute); },
      function (value) { if (value) this.setAttribute(attribute, ""); else this.removeAttribute(attribute); }
    ];
  };
  var number = function (fallback) {
    return function (attribute) {
      return [
        function () { var held = parseInt(this.getAttribute(attribute), 10); return isNaN(held) ? fallback : held; },
        function (value) { this.setAttribute(attribute, String(Math.trunc(Number(value)) || 0)); }
      ];
    };
  };
  var link = function (attribute) {
    return [
      function () {
        var held = this.getAttribute(attribute);
        if (held === null) return "";
        try { return new URL(held, document.baseURI).href; } catch (_) { return held; }
      },
      function (value) { this.setAttribute(attribute, String(value)); }
    ];
  };
  // An attribute limited to known values; others read as `fallback`.
  var choice = function (values, fallback) {
    return function (attribute) {
      return [
        function () { var held = (this.getAttribute(attribute) || "").toLowerCase(); return values.indexOf(held) >= 0 ? held : fallback; },
        function (value) { this.setAttribute(attribute, String(value)); }
      ];
    };
  };

  // ---- Attributes as properties ----------------------------------------------------------
  var html = [HTMLElement];
  reflect(html, "accessKey enterKeyHint inputMode nonce popover", text);
  reflect(html, "hidden autofocus inert", flag);
  accessor(HTMLElement, "draggable", function () {
    var held = this.getAttribute("draggable");
    return held === "true" || (held !== "false" && (this.tagName === "IMG" || (this.tagName === "A" && this.hasAttribute("href"))));
  }, function (value) { this.setAttribute("draggable", String(!!value)); });
  accessor(HTMLElement, "spellcheck", function () { return this.getAttribute("spellcheck") !== "false"; }, function (value) { this.setAttribute("spellcheck", String(!!value)); });
  accessor(HTMLElement, "translate", function () { return this.getAttribute("translate") !== "no"; }, function (value) { this.setAttribute("translate", value ? "yes" : "no"); });
  accessor(HTMLElement, "contentEditable", function () { return this.getAttribute("contenteditable") || (this.hasAttribute("contenteditable") ? "true" : "inherit"); }, function (value) { this.setAttribute("contenteditable", String(value)); });
  accessor(HTMLElement, "isContentEditable", function () { var host = this.closest("[contenteditable]"); return !!host && host.contentEditable !== "false"; });
  accessor(HTMLElement, "tabIndex", function () {
    var held = parseInt(this.getAttribute("tabindex"), 10);
    if (!isNaN(held)) return held;
    return /^(A|AREA|BUTTON|INPUT|SELECT|TEXTAREA|IFRAME|SUMMARY)$/.test(this.tagName) ? 0 : -1;
  }, function (value) { this.setAttribute("tabindex", String(Math.trunc(Number(value)) || 0)); });
  accessor(HTMLElement, "outerText", function () { return this.innerText; }, function (value) { this.replaceWith(String(value)); });
  accessor(HTMLElement, "offsetParent", function () {
    for (var at = this.parentElement; at; at = at.parentElement) {
      if (at.tagName === "BODY" || getComputedStyle(at).position !== "static") return this.isConnected ? at : null;
    }
    return null;
  });
  reflect([Element], "slot", text);
  accessor(Element, "part", function () { return (this.getAttribute("part") || "").split(/\s+/).filter(Boolean); }, function (value) { this.setAttribute("part", String(value)); });
  reflect([Element], "role", nullable);
  each("Atomic AutoComplete Busy Checked ColCount ColIndex ColSpan Current Description Disabled Expanded HasPopup Hidden Invalid KeyShortcuts Label Level Live Modal MultiLine MultiSelectable Orientation Placeholder PosInSet Pressed ReadOnly Relevant Required RoleDescription RowCount RowIndex RowSpan Selected SetSize Sort ValueMax ValueMin ValueNow ValueText", function (name) {
    reflect([Element], "aria" + name + ":aria-" + name.toLowerCase(), nullable);
  });
  reflect(types("Div Paragraph Heading Table TableRow TableCell TableSection Image IFrame HR Legend"), "align", text);

  reflect(types("Anchor Area"), "target download ping referrerPolicy", text);
  reflect(types("Anchor"), "hreflang type name", text);
  reflect(types("Area"), "alt coords shape", text);
  accessor(HTMLAnchorElement, "text", function () { return this.textContent; }, function (value) { this.textContent = value; });
  each("username password", function (name) {
    accessor(HTMLAnchorElement, name, function () { try { return new URL(this.href)[name]; } catch (_) { return ""; } }, function () {});
  });
  reflect(types("Image"), "srcset sizes alt name useMap", text);
  reflect(types("Image"), "isMap", flag);
  reflect(types("Image IFrame"), "referrerPolicy", text);
  reflect(types("Image IFrame"), "loading", choice(["lazy", "eager"], "eager"));
  reflect(types("Image"), "decoding", choice(["sync", "async", "auto"], "auto"));
  reflect(types("Image Script Link"), "fetchPriority", choice(["high", "low", "auto"], "auto"));
  reflect(types("Image Script Link Media"), "crossOrigin", nullable);
  each("width height", function (name) {
    accessor(HTMLImageElement, name, function () {
      var held = parseInt(this.getAttribute(name), 10);
      if (!isNaN(held)) return held;
      var size = this.getBoundingClientRect()[name];
      return this.isConnected ? Math.round(size) : 0;
    }, function (value) { this.setAttribute(name, String(Math.trunc(Number(value)) || 0)); });
  });
  each("naturalWidth:width naturalHeight:height", function (entry) {
    var at = entry.split(":");
    accessor(HTMLImageElement, at[0], function () {
      var outcome = imageOutcome(this);
      if (outcome) return outcome.ok ? outcome[at[1]] : 0;
      return this.complete && this.currentSrc ? this[at[1]] : 0;
    });
  });
  // What the host found when it fetched the image's current source, if it has looked yet.
  function imageOutcome(image) {
    var outcome = image.__lumen_image;
    return outcome && outcome.src === image.__lumen_image_source ? outcome : null;
  }
  accessor(HTMLImageElement, "complete", function () {
    return !this.__lumen_image_source || imageOutcome(this) !== null || document.readyState !== "loading";
  });
  accessor(HTMLImageElement, "currentSrc", function () {
    var shown = this.__lumen_image_source;
    try { return shown && new URL(shown, document.baseURI).href; } catch (_) { return shown; }
  });
  accessor(HTMLImageElement, "x", function () { return this.getBoundingClientRect().left; });
  accessor(HTMLImageElement, "y", function () { return this.getBoundingClientRect().top; });
  hidden(HTMLImageElement.prototype, { decode() { return NativePromise.resolve(); } });

  reflect(types("Script"), "charset integrity referrerPolicy event", text);
  reflect(types("Script Style Source Embed Object"), "type", text);
  reflect(types("Script"), "defer noModule", flag);
  accessor(HTMLScriptElement, "text", function () { return this.textContent; }, function (value) { this.textContent = value; });
  accessor(HTMLScriptElement, "async", function () {
    return this.hasAttribute("async") || (this.__lib_made === true && !this.hasAttribute("src") ? true : false);
  }, function (value) { if (value) this.setAttribute("async", ""); else this.removeAttribute("async"); });
  hidden(HTMLScriptElement, { supports(kind) { return /^(classic|module|importmap)$/.test(kind); } });
  reflect(types("Link"), "as type media integrity hreflang imageSrcset imageSizes referrerPolicy sizes", text);
  reflect(types("Style Source"), "media", text);
  reflect(types("Meta"), "name content httpEquiv:http-equiv media scheme", text);
  reflect(types("Base"), "target", text);
  accessor(HTMLBaseElement, "href", function () { try { return new URL(this.getAttribute("href") || "", location.href).href; } catch (_) { return ""; } }, function (value) { this.setAttribute("href", String(value)); });
  reflect(types("IFrame"), "srcdoc name width height allow", text);
  reflect(types("IFrame"), "allowFullscreen", flag);
  accessor(HTMLIFrameElement, "sandbox", function () { return (this.getAttribute("sandbox") || "").split(/\s+/).filter(Boolean); }, function (value) { this.setAttribute("sandbox", String(value)); });
  reflect(types("Media"), "preload", text);
  reflect(types("Video"), "poster", link);
  reflect(types("Video"), "playsInline", flag);
  reflect(types("Video"), "width height", number(0));
  each("buffered seekable played", function (name) {
    accessor(HTMLMediaElement, name, function () { return { length: 0, start() { throw new DOMException("no range", "IndexSizeError"); }, end() { throw new DOMException("no range", "IndexSizeError"); } }; });
  });
  // A media element's track lists: no tracks are decoded, so each is empty, but pages iterate
  // them and listen for their changes.
  function trackList() {
    var list = Object.assign(new EventTarget(), {
      length: 0,
      item() { return null; },
      getTrackById() { return null; }
    });
    list[Symbol.iterator] = function () { return [][Symbol.iterator](); };
    return list;
  }
  each("textTracks audioTracks videoTracks", function (name) {
    accessor(HTMLMediaElement, name, function () { return this["__lib_" + name] || (this["__lib_" + name] = trackList()); });
  });
  reflect(types("OList"), "type", text);
  reflect(types("OList"), "start", number(1));
  reflect(types("OList"), "reversed", flag);
  reflect(types("Details Dialog"), "open", flag);
  reflect(types("Slot Map Param"), "name", text);
  reflect(types("Source"), "srcset sizes", text);
  reflect(types("Source Embed Track"), "src", link);
  reflect(types("Object"), "data", link);
  reflect(types("Track"), "kind srclang label", text);
  reflect(types("Track"), "default", flag);
  function cueList() {
    var list = Object.assign([], { getCueById() { return null; } });
    return list;
  }
  function makeTextTrack(el) {
    var track = Object.assign(new EventTarget(), {
      kind: el.kind || "subtitles",
      label: el.label || "",
      language: el.srclang || "",
      id: el.id || "",
      mode: "disabled",
      cues: cueList(),
      activeCues: cueList(),
      addCue() {},
      removeCue() {}
    });
    return track;
  }
  accessor(HTMLTrackElement, "track", function () {
    return this.__lib_track || (this.__lib_track = makeTextTrack(this));
  });
  accessor(HTMLTrackElement, "readyState", function () { return 0; });
  Object.assign(HTMLTrackElement, { NONE: 0, LOADING: 1, LOADED: 2, ERROR: 3 });
  reflect(types("Time Mod"), "dateTime", text);
  reflect(types("TableCell"), "headers scope abbr", text);
  reflect(types("TableCell"), "colSpan rowSpan", number(1));
  reflect(types("Table"), "border cellPadding cellSpacing width summary", text);
  reflect(types("Body"), "bgColor background link vLink aLink", text);

  // ---- Forms -----------------------------------------------------------------------------
  var fields = types("Input Button Select TextArea FieldSet Output Object");
  var inputs = types("Input Select TextArea");
  reflect(fields.concat(types("Form IFrame Image Map Meta")), "name", text);
  reflect(inputs, "required", flag);
  reflect(inputs.concat(types("Form")), "autocomplete", text);
  reflect(types("Input TextArea"), "placeholder dirName", text);
  reflect(types("Input TextArea"), "readOnly", flag);
  reflect(types("Input TextArea"), "maxLength minLength", number(-1));
  reflect(types("Input"), "min max step pattern accept alt", text);
  reflect(types("Input Select"), "multiple", flag);
  reflect(types("Input"), "defaultValue:value", text);
  reflect(types("Input"), "defaultChecked:checked", flag);
  reflect(types("Input"), "size", number(20));
  reflect(types("Input"), "src", link);
  reflect(types("Input Button"), "formAction formMethod formTarget formEnctype", text);
  reflect(types("Input Button"), "formNoValidate", flag);
  reflect(types("Input"), "type", choice("hidden text search tel url email password date month week time datetime-local number range color checkbox radio file submit image reset button".split(" "), "text"));
  reflect(types("Button"), "type", choice(["submit", "reset", "button"], "submit"));
  reflect(types("TextArea"), "wrap", text);
  reflect(types("TextArea"), "rows", number(2));
  reflect(types("TextArea"), "cols", number(20));
  reflect(types("Select"), "size", number(0));
  accessor(HTMLTextAreaElement, "type", function () { return "textarea"; });
  accessor(HTMLTextAreaElement, "defaultValue", function () { return this.textContent; }, function (value) { this.textContent = value; });
  accessor(HTMLTextAreaElement, "textLength", function () { return this.value.length; });
  accessor(HTMLFieldSetElement, "type", function () { return "fieldset"; });
  accessor(HTMLOutputElement, "type", function () { return "output"; });
  fields.concat(types("Option Label Legend")).forEach(function (type) {
    accessor(type, "form", function () {
      if (this.tagName === "LABEL") return this.control ? this.control.form : null;
      var id = this.getAttribute("form");
      return id ? document.getElementById(id) : this.closest("form");
    });
  });
  fields.concat(types("Meter Progress")).forEach(function (type) {
    accessor(type, "labels", function () {
      var id = this.id, found = id ? Array.from(this.getRootNode().querySelectorAll("label")).filter(function (label) { return label.htmlFor === id; }) : [];
      var around = this.closest("label");
      if (around && !around.htmlFor && found.indexOf(around) < 0) found.push(around);
      return found;
    });
  });
  reflect(types("Label Output"), "htmlFor:for", text);
  var labelable = "input:not([type=hidden]),button,select,textarea,output,meter,progress";
  accessor(HTMLLabelElement, "control", function () { return this.htmlFor ? document.getElementById(this.htmlFor) : this.querySelector(labelable); });
  accessor(HTMLInputElement, "list", function () { var id = this.getAttribute("list"); return id ? document.getElementById(id) : null; });
  accessor(HTMLInputElement, "files", function () { return this.type === "file" ? this.__lib_files || [] : null; }, function (value) { this.__lib_files = value; });
  accessor(HTMLInputElement, "indeterminate", function () { return !!this.__lib_indeterminate; }, function (value) { this.__lib_indeterminate = !!value; });
  accessor(HTMLInputElement, "valueAsNumber", function () { return this.value === "" ? NaN : /^(date|month|datetime-local)$/.test(this.type) ? Date.parse(this.value) : Number(this.value); }, function (value) { this.value = isNaN(value) ? "" : String(value); });
  accessor(HTMLInputElement, "valueAsDate", function () { var time = Date.parse(this.value); return isNaN(time) ? null : new Date(time); }, function (value) { this.value = value ? value.toISOString().slice(0, 10) : ""; });
  types("Input TextArea").forEach(function (type) {
    var range = function (field) { return field.__lib_range || [field.value.length, field.value.length, "none"]; };
    accessor(type, "selectionStart", function () { return range(this)[0]; }, function (value) { this.setSelectionRange(value, Math.max(value, range(this)[1])); });
    accessor(type, "selectionEnd", function () { return range(this)[1]; }, function (value) { this.setSelectionRange(Math.min(value, range(this)[0]), value); });
    accessor(type, "selectionDirection", function () { return range(this)[2]; }, function (value) { range(this)[2] = value; });
    hidden(type.prototype, {
      select() { this.setSelectionRange(0, this.value.length); },
      setSelectionRange(start, end, direction) {
        var size = this.value.length;
        this.__lib_range = [Math.min(start, size), Math.min(Math.max(start, end), size), direction || "none"];
      },
      setRangeText(replacement, start, end) {
        if (start === undefined) { start = this.selectionStart; end = this.selectionEnd; }
        this.value = this.value.slice(0, start) + replacement + this.value.slice(end);
      }
    });
  });
  var step = function (field, count) {
    var by = Number(field.step) || 1, value = (Number(field.value) || 0) + by * count;
    if (field.min !== "") value = Math.max(value, Number(field.min));
    if (field.max !== "") value = Math.min(value, Number(field.max));
    field.value = String(value);
  };
  hidden(HTMLInputElement.prototype, {
    stepUp(count) { step(this, count === undefined ? 1 : count); },
    stepDown(count) { step(this, -(count === undefined ? 1 : count)); },
    showPicker() {}
  });

  var flaws = "valueMissing typeMismatch patternMismatch tooLong tooShort rangeUnderflow rangeOverflow stepMismatch badInput customError".split(" ");
  var judge = function (field) {
    var out = {}, value = field.value === undefined ? "" : String(field.value), kind = field.type;
    flaws.forEach(function (flaw) { out[flaw] = false; });
    if (kind === "radio") {
      // One required button makes its whole group required.
      var group = field.name ? Array.from(field.getRootNode().querySelectorAll("input[type=radio]")).filter(function (other) {
        return other.name === field.name && other.form === field.form;
      }) : [field];
      out.valueMissing = group.some(function (other) { return other.required; }) && !group.some(function (other) { return other.checked; });
    } else if (field.required) {
      out.valueMissing = kind === "checkbox" ? !field.checked : kind === "file" ? !field.files.length : value === "";
    }
    if (value !== "") {
      if (kind === "email") out.typeMismatch = !/^[^\s@]+@[^\s@]+$/.test(value);
      if (kind === "url") out.typeMismatch = !URL.canParse(value);
      if (field.pattern) { try { out.patternMismatch = !new RegExp("^(?:" + field.pattern + ")$").test(value); } catch (_) { out.patternMismatch = false; } }
      if (field.maxLength >= 0) out.tooLong = value.length > field.maxLength && !!field.__lib_edited;
      if (kind === "number" || kind === "range") {
        out.badInput = isNaN(Number(value));
        if (field.min) out.rangeUnderflow = Number(value) < Number(field.min);
        if (field.max) out.rangeOverflow = Number(value) > Number(field.max);
      }
    }
    out.customError = !!field.__lib_message;
    out.valid = !flaws.some(function (flaw) { return out[flaw]; });
    return out;
  };
  fields.forEach(function (type) {
    accessor(type, "validity", function () { return judge(this); });
    accessor(type, "willValidate", function () { return !host.request("isDisabled", this) && !this.readOnly && !/^(hidden|button|reset|fieldset|output)$/.test(this.type) && !this.closest("datalist"); });
    accessor(type, "validationMessage", function () {
      var state = judge(this);
      return state.valid ? "" : this.__lib_message || (state.valueMissing ? "Please fill out this field." : "Please match the requested format.");
    });
    hidden(type.prototype, {
      checkValidity() {
        if (!this.willValidate || judge(this).valid) return true;
        this.dispatchEvent(new Event("invalid", { cancelable: true }));
        return false;
      },
      reportValidity() { return this.checkValidity(); },
      setCustomValidity(message) { this.__lib_message = String(message); }
    });
  });

  reflect(types("Form"), "action formAction", link);
  reflect(types("Form"), "target acceptCharset:accept-charset rel", text);
  reflect(types("Form"), "noValidate", flag);
  reflect(types("Form"), "method", choice(["get", "post", "dialog"], "get"));
  each("enctype encoding", function (name) {
    reflect(types("Form"), name + ":enctype", choice(["application/x-www-form-urlencoded", "multipart/form-data", "text/plain"], "application/x-www-form-urlencoded"));
  });
  // Lists scripts index by position, by name and by id.
  var named = function (list) {
    list.forEach(function (item) {
      each("id name", function (key) {
        var name = item.getAttribute && item.getAttribute(key);
        if (name && list[name] === undefined) Object.defineProperty(list, name, { value: item, enumerable: false, configurable: true });
      });
    });
    return list;
  };
  var listed = "input,button,select,textarea,fieldset,output,object";
  var controls = function (owner) {
    var form = owner.tagName === "FORM", all = form && owner.id ? owner.getRootNode() : owner;
    return named(Array.from(all.querySelectorAll(listed)).filter(function (field) { return field.type !== "image" && (!form || field.form === owner); }));
  };
  types("Form FieldSet").forEach(function (type) { accessor(type, "elements", function () { return controls(this); }); });
  accessor(HTMLFormElement, "length", function () { return controls(this).length; });
  hidden(HTMLFormElement.prototype, {
    checkValidity() { return controls(this).filter(function (field) { return field.checkValidity && !field.checkValidity(); }).length === 0; },
    reportValidity() { return this.checkValidity(); },
    reset() {
      if (!this.dispatchEvent(new Event("reset", { bubbles: true, cancelable: true }))) return;
      controls(this).forEach(function (field) {
        if (/^(checkbox|radio)$/.test(field.type)) field.checked = field.defaultChecked;
        else if (field.tagName === "SELECT") Array.from(field.options).forEach(function (option) { option.selected = option.defaultSelected; });
        else if (field.defaultValue !== undefined && !/^(submit|button|reset|image|hidden)$/.test(field.type)) field.value = field.defaultValue;
      });
    },
    submit() { send(this, null); },
    requestSubmit(submitter) {
      if (submitter === undefined) submitter = null;
      if (submitter !== null) {
        if (!host.request("isSubmitButton", submitter)) throw new TypeError("Failed to execute 'requestSubmit' on 'HTMLFormElement': the specified element is not a submit button.");
        if (submitter.form !== this) throw new DOMException("The specified element is not owned by this form element.", "NotFoundError");
      }
      submit(this, submitter);
    }
  });

  // Loads what the form asks for, without the `submit` event.
  var send = function (form, submitter) {
    if (!form.isConnected) return;
    var data = host.entriesOf(form, submitter);
    if (!data || !form.isConnected) return;
    var setting = function (name) {
      var held = submitter && submitter.getAttribute("form" + name);
      return held === null ? form.getAttribute(name) : held;
    };
    var method = (setting("method") || "").trim().toLowerCase(), enctype = (setting("enctype") || "").trim().toLowerCase();
    if (method === "dialog") {
      var dialog = form.closest("dialog");
      if (dialog && dialog.open) dialog.close(submitter && submitter.hasAttribute("value") ? submitter.getAttribute("value") : undefined);
      return;
    }
    var action = (setting("action") || "").trim(), url = action, target = setting("target");
    try { url = action ? new URL(action, document.baseURI).href : location.href; } catch (_) { /* the engine reports it */ }
    if (method === "post") {
      var body = host.encodeForm(data, enctype);
      host.request("send", url, body.text, body.type, target, form);
      return;
    }
    var parts = /^([^?#]*)(?:\?[^#]*)?(#[^]*)?$/.exec(url);
    host.request("send", parts[1] + "?" + host.encodeForm(data, "").text + (parts[2] || ""), null, "", target, form);
  };
  // Whether the user may submit the form. Otherwise its first wrong field gets the focus.
  var acceptable = function (form, submitter) {
    if (form.hasAttribute("novalidate") || (submitter && submitter.hasAttribute("formnovalidate"))) return true;
    var wrong = controls(form).filter(function (field) { return field.willValidate && !judge(field).valid; });
    var untold = wrong.filter(function (field) { return field.dispatchEvent(new Event("invalid", { cancelable: true })); });
    if (untold.length) host.request("focus", untold[0]);
    return !wrong.length;
  };
  var submitting = new WeakSet();
  var submit = function (form, submitter) {
    if (!form.isConnected || submitting.has(form)) return;
    submitting.add(form);
    var allowed = false;
    try {
      allowed = acceptable(form, submitter)
        && form.dispatchEvent(new SubmitEvent("submit", { bubbles: true, cancelable: true, submitter: submitter }));
    } finally { submitting.delete(form); }
    if (allowed) send(form, submitter);
  };
  var clicking = new WeakSet();
  // The engine does what a click of the element does, whoever dispatches the event.
  var click = function (element) {
    if (clicking.has(element) || host.request("isDisabled", element)) return;
    clicking.add(element);
    try {
      element.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, composed: true, view: global }));
    } finally { clicking.delete(element); }
  };
  hidden(HTMLElement.prototype, { click() { click(this); } });
  var reset = HTMLFormElement.prototype.reset;
  host.submit = submit;
  host.reset = function (form) { reset.call(form); };
  host.click = click;
  host.toggled = function (details) {
    var open = details.hasAttribute("open");
    setTimeout(function () {
      details.dispatchEvent(new ToggleEvent("toggle", { oldState: open ? "closed" : "open", newState: open ? "open" : "closed" }));
    }, 0);
  };

  var optionsOf = function (select) { return named(Array.from(select.querySelectorAll("option"))); };
  var chosen = function (select) {
    var all = Array.from(select.querySelectorAll("option"));
    var picked = all.filter(function (option) { return option.__lib_selected === undefined ? option.hasAttribute("selected") : option.__lib_selected; });
    if (select.multiple) return picked;
    if (picked.length) return [picked[picked.length - 1]];
    if (select.__lib_cleared) return [];
    var first = all.find(function (option) { return !option.hasAttribute("disabled"); });
    return first && select.size <= 1 ? [first] : [];
  };
  var pick = function (select, option) {
    Array.from(select.querySelectorAll("option")).forEach(function (other) { other.__lib_selected = other === option; });
    select.__lib_cleared = !option;
  };
  accessor(HTMLSelectElement, "type", function () { return this.multiple ? "select-multiple" : "select-one"; });
  accessor(HTMLSelectElement, "options", function () {
    var select = this, list = optionsOf(this);
    hidden(list, {
      add(option, before) { select.add(option, before); },
      remove(index) { select.remove(index); },
      get selectedIndex() { return select.selectedIndex; },
      set selectedIndex(index) { select.selectedIndex = index; }
    });
    return list;
  });
  accessor(HTMLSelectElement, "length", function () { return optionsOf(this).length; }, function (size) { optionsOf(this).slice(size).forEach(function (option) { option.remove(); }); });
  accessor(HTMLSelectElement, "selectedOptions", function () { return chosen(this); });
  accessor(HTMLSelectElement, "selectedIndex", function () { var first = chosen(this)[0]; return first ? optionsOf(this).indexOf(first) : -1; }, function (index) { pick(this, optionsOf(this)[index] || null); });
  accessor(HTMLSelectElement, "value", function () { var first = chosen(this)[0]; return first ? first.value : ""; }, function (value) {
    value = String(value);
    pick(this, optionsOf(this).find(function (option) { return option.value === value; }) || null);
  });
  hidden(HTMLSelectElement.prototype, {
    add(option, before) { this.insertBefore(option, typeof before === "number" ? optionsOf(this)[before] || null : before || null); },
    remove(index) {
      if (index === undefined) { if (this.parentNode) this.parentNode.removeChild(this); return; }
      var option = optionsOf(this)[index];
      if (option) option.parentNode.removeChild(option);
    },
    item(index) { return optionsOf(this)[index] || null; },
    namedItem(name) { return optionsOf(this).find(function (option) { return option.id === name || option.getAttribute("name") === name; }) || null; }
  });
  accessor(HTMLOptionElement, "text", function () { return this.textContent.trim().replace(/\s+/g, " "); }, function (value) { this.textContent = value; });
  accessor(HTMLOptionElement, "value", function () { var held = this.getAttribute("value"); return held === null ? this.text : held; }, function (value) { this.setAttribute("value", String(value)); });
  accessor(HTMLOptionElement, "label", function () { return this.getAttribute("label") || this.text; }, function (value) { this.setAttribute("label", String(value)); });
  reflect(types("Option"), "defaultSelected:selected", flag);
  accessor(HTMLOptionElement, "selected", function () {
    var select = this.closest("select");
    return select ? chosen(select).indexOf(this) >= 0 : this.__lib_selected === undefined ? this.defaultSelected : this.__lib_selected;
  }, function (value) {
    var select = this.closest("select");
    if (value && select && !select.multiple) pick(select, this); else this.__lib_selected = !!value;
  });
  accessor(HTMLOptionElement, "index", function () { var select = this.closest("select"); return select ? optionsOf(select).indexOf(this) : 0; });
  reflect(types("OptGroup"), "label", text);
  accessor(HTMLDataListElement, "options", function () { return optionsOf(this); });
  each("max:1 value:0", function (entry) {
    var at = entry.split(":");
    accessor(HTMLProgressElement, at[0], function () { var held = parseFloat(this.getAttribute(at[0])); return isNaN(held) ? Number(at[1]) : held; }, function (value) { this.setAttribute(at[0], String(Number(value))); });
  });
  accessor(HTMLProgressElement, "position", function () { return this.hasAttribute("value") ? this.value / this.max : -1; });

  // ---- Tables ----------------------------------------------------------------------------
  var childrenNamed = function (node, names) { return Array.from(node.children).filter(function (child) { return names.indexOf(child.tagName) >= 0; }); };
  var rowsOf = function (table) {
    var rows = [];
    Array.from(table.children).forEach(function (part) {
      if (part.tagName === "TR") rows.push(part);
      else if (/^(THEAD|TBODY|TFOOT)$/.test(part.tagName)) rows.push(...childrenNamed(part, ["TR"]));
    });
    return rows;
  };
  var insertAt = function (parent, list, index, tag) {
    var made = document.createElement(tag);
    if (index === undefined || index === -1 || index === list.length) {
      var last = list[list.length - 1];
      if (last) last.parentNode.insertBefore(made, last.nextSibling); else parent.appendChild(made);
    } else list[index].parentNode.insertBefore(made, list[index]);
    return made;
  };
  var removeAt = function (list, index) { var gone = list[index === -1 ? list.length - 1 : index]; if (gone) gone.parentNode.removeChild(gone); };
  accessor(HTMLTableElement, "rows", function () { return rowsOf(this); });
  accessor(HTMLTableElement, "tBodies", function () { return childrenNamed(this, ["TBODY"]); });
  each("tHead:thead:THead tFoot:tfoot:TFoot caption:caption:Caption", function (entry) {
    var at = entry.split(":");
    accessor(HTMLTableElement, at[0], function () { return childrenNamed(this, [at[1].toUpperCase()])[0] || null; });
    hidden(HTMLTableElement.prototype, {
      ["create" + at[2]]() {
        if (this[at[0]]) return this[at[0]];
        var made = document.createElement(at[1]);
        if (at[1] === "tfoot") this.appendChild(made); else this.insertBefore(made, this.firstChild);
        return made;
      },
      ["delete" + at[2]]() { if (this[at[0]]) this.removeChild(this[at[0]]); }
    });
  });
  hidden(HTMLTableElement.prototype, {
    createTBody() { return this.appendChild(document.createElement("tbody")); },
    insertRow(index) { var body = this.tBodies[0]; if (!rowsOf(this).length && !body) body = this.createTBody(); return insertAt(body || this, rowsOf(this), index, "tr"); },
    deleteRow(index) { removeAt(rowsOf(this), index); }
  });
  accessor(HTMLTableSectionElement, "rows", function () { return childrenNamed(this, ["TR"]); });
  hidden(HTMLTableSectionElement.prototype, {
    insertRow(index) { return insertAt(this, this.rows, index, "tr"); },
    deleteRow(index) { removeAt(this.rows, index); }
  });
  accessor(HTMLTableRowElement, "cells", function () { return childrenNamed(this, ["TD", "TH"]); });
  accessor(HTMLTableRowElement, "rowIndex", function () { var table = this.closest("table"); return table ? rowsOf(table).indexOf(this) : -1; });
  accessor(HTMLTableRowElement, "sectionRowIndex", function () { return this.parentNode ? childrenNamed(this.parentNode, ["TR"]).indexOf(this) : -1; });
  hidden(HTMLTableRowElement.prototype, {
    insertCell(index) { return insertAt(this, this.cells, index, "td"); },
    deleteCell(index) { removeAt(this.cells, index); }
  });
  accessor(HTMLTableCellElement, "cellIndex", function () { return this.parentNode ? this.parentNode.cells.indexOf(this) : -1; });

  hidden(HTMLDialogElement.prototype, {
    show() { this.open = true; },
    showModal() { this.open = true; },
    close(value) {
      if (!this.open) return;
      this.open = false;
      if (value !== undefined) this.returnValue = value;
      this.dispatchEvent(new Event("close"));
    }
  });
  accessor(HTMLDialogElement, "returnValue", function () { return this.__lib_return || ""; }, function (value) { this.__lib_return = String(value); });

  // ---- Nodes -----------------------------------------------------------------------------
  var chain = function (node) { var out = []; for (; node; node = node.parentNode) out.unshift(node); return out; };
  var attributesOf = function (element) { return element.getAttributeNames().sort().map(function (name) { return name + "=" + element.getAttribute(name); }).join("\n"); };
  var htmlSpace = "http://www.w3.org/1999/xhtml", svgSpace = "http://www.w3.org/2000/svg";
  hidden(Node.prototype, {
    hasChildNodes() { return this.firstChild !== null; },
    isSameNode(other) { return this === other; },
    isEqualNode(other) {
      if (!other || this.nodeType !== other.nodeType || this.nodeName !== other.nodeName || this.nodeValue !== other.nodeValue) return false;
      if (this.nodeType === 1 && attributesOf(this) !== attributesOf(other)) return false;
      var mine = Array.from(this.childNodes), theirs = Array.from(other.childNodes);
      return mine.length === theirs.length && mine.every(function (child, index) { return child.isEqualNode(theirs[index]); });
    },
    compareDocumentPosition(other) {
      if (this === other) return 0;
      var mine = chain(this), theirs = chain(other);
      if (mine[0] !== theirs[0]) return 1 | 32 | 2;
      var at = 0;
      while (at < mine.length && at < theirs.length && mine[at] === theirs[at]) at++;
      if (at === mine.length) return 16 | 4;
      if (at === theirs.length) return 8 | 2;
      var siblings = Array.from(mine[at - 1].childNodes);
      return siblings.indexOf(mine[at]) < siblings.indexOf(theirs[at]) ? 4 : 2;
    },
    normalize() {
      var node = this.firstChild;
      while (node) {
        var next = node.nextSibling;
        if (node.nodeType === 3) {
          if (node.data === "") this.removeChild(node);
          else while (next && next.nodeType === 3) { node.data += next.data; var after = next.nextSibling; this.removeChild(next); next = after; }
        } else node.normalize();
        node = next;
      }
    },
    lookupNamespaceURI(prefix) { return prefix ? null : this.namespaceURI || htmlSpace; },
    lookupPrefix() { return null; },
    isDefaultNamespace(space) { return space === (this.namespaceURI || htmlSpace); }
  });
  each("DISCONNECTED:1 PRECEDING:2 FOLLOWING:4 CONTAINS:8 CONTAINED_BY:16 IMPLEMENTATION_SPECIFIC:32", function (entry) {
    var at = entry.split(":"), name = "DOCUMENT_POSITION_" + at[0];
    hidden(Node, { [name]: Number(at[1]) });
    hidden(Node.prototype, { [name]: Number(at[1]) });
  });
  accessor(Node, "baseURI", function () { return document.baseURI; });
  accessor(Element, "namespaceURI", function () { return this instanceof SVGElement || this.closest("svg") ? svgSpace : this.closest("math") ? "http://www.w3.org/1998/Math/MathML" : htmlSpace; });
  accessor(Element, "prefix", function () { return null; });
  accessor(Element, "childElementCount", function () { return this.children.length; });
  var markup = function (node) {
    var holder = document.createElement("template");
    holder.content.appendChild(node.cloneNode(true));
    return holder.innerHTML;
  };
  accessor(Element, "outerHTML", Object.getOwnPropertyDescriptor(Element.prototype, "outerHTML").get, function (value) {
    var parent = this.parentNode;
    if (!parent) return;
    var holder = document.createElement("template");
    holder.innerHTML = String(value);
    parent.replaceChild(holder.content, this);
  });
  each("scrollTop scrollLeft", function (name) {
    var slot = "__lib_" + name;
    accessor(Element, name, function () { return this[slot] || 0; }, function (value) {
      var limit = name === "scrollTop" ? this.scrollHeight - this.clientHeight : this.scrollWidth - this.clientWidth;
      this[slot] = Math.max(0, Math.min(Number(value) || 0, Math.max(0, limit || 0)));
    });
  });
  var attributeNode = function (element, name) {
    var made = {
      name: name, localName: name, nodeName: name, nodeType: 2, specified: true, ownerElement: element, namespaceURI: null, prefix: null, __lib_value: "",
      get value() { return element ? element.getAttribute(name) || "" : this.__lib_value; },
      set value(value) { if (element) element.setAttribute(name, String(value)); else this.__lib_value = String(value); },
      get nodeValue() { return this.value; }, set nodeValue(value) { this.value = value; },
      get textContent() { return this.value; }, set textContent(value) { this.value = value; }
    };
    return made;
  };
  var DocumentTimeline = class DocumentTimeline {
    constructor(options) { this.__lib_origin = (options && Number(options.originTime)) || 0; }
    get currentTime() { return Math.max(0, performance.now() - this.__lib_origin); }
    get [Symbol.toStringTag]() { return "DocumentTimeline"; }
  };
  var timeline = new DocumentTimeline();
  var normalizeTiming = function (options) {
    if (typeof options === "number") return { duration: options };
    return options && typeof options === "object" ? Object.assign({}, options) : {};
  };
  var normalizeKeyframes = function (frames) {
    if (!frames) return [];
    if (Array.isArray(frames)) return frames.slice();
    if (typeof frames === "object") {
      var keys = Object.keys(frames), len = 0;
      keys.forEach(function (k) { if (Array.isArray(frames[k]) && frames[k].length > len) len = frames[k].length; });
      if (len === 0) return [Object.assign({}, frames)];
      var out = [];
      for (var i = 0; i < len; i++) {
        var frame = {};
        keys.forEach(function (k) { var v = frames[k]; frame[k] = Array.isArray(v) ? v[Math.min(i, v.length - 1)] : v; });
        out.push(frame);
      }
      return out;
    }
    return [];
  };
  var AnimationEffect = class AnimationEffect {
    getTiming() { return {}; }
    getComputedTiming() { return {}; }
    updateTiming() {}
    get [Symbol.toStringTag]() { return "AnimationEffect"; }
  };
  var KeyframeEffect = class KeyframeEffect extends AnimationEffect {
    constructor(target, frames, options) {
      super();
      if (target instanceof KeyframeEffect && frames === undefined) {
        this.target = target.target;
        this.pseudoElement = target.pseudoElement;
        this.composite = target.composite;
        this.iterationComposite = target.iterationComposite;
        this.__lib_frames = target.getKeyframes();
        this.__lib_timing = target.getTiming();
      } else {
        this.target = target === undefined ? null : target;
        var opts = normalizeTiming(options);
        this.pseudoElement = opts.pseudoElement || null;
        this.composite = opts.composite || "replace";
        this.iterationComposite = opts.iterationComposite || "replace";
        this.__lib_frames = normalizeKeyframes(frames);
        this.__lib_timing = opts;
      }
    }
    getKeyframes() { return this.__lib_frames.slice(); }
    setKeyframes(frames) { this.__lib_frames = normalizeKeyframes(frames); }
    getTiming() { return Object.assign({ delay: 0, direction: "normal", duration: "auto", easing: "linear", endDelay: 0, fill: "auto", iterationStart: 0, iterations: 1 }, this.__lib_timing); }
    getComputedTiming() {
      var t = this.getTiming(), dur = typeof t.duration === "number" ? t.duration : 0;
      return Object.assign({}, t, { activeDuration: dur * (t.iterations || 1), endTime: (t.delay || 0) + dur * (t.iterations || 1) + (t.endDelay || 0), localTime: 0, progress: 1, currentIteration: 0 });
    }
    updateTiming(timing) { if (timing && typeof timing === "object") Object.assign(this.__lib_timing, timing); }
    get [Symbol.toStringTag]() { return "KeyframeEffect"; }
  };
  // Animations are not run frame by frame: they finish at once, with the styles of the last
  // keyframe when those are kept (`fill: "forwards"`).
  var Animation = class Animation extends EventTarget {
    constructor(effect, tl) {
      super();
      var made = this;
      var settled = NativePromise.withResolvers();
      settled.promise.catch(function () {});
      this.__lib_settled = settled;
      this.effect = effect || null;
      this.timeline = tl === undefined ? timeline : tl;
      this.playState = "idle";
      this.currentTime = 0;
      this.startTime = null;
      this.playbackRate = 1;
      this.id = (effect && effect.__lib_timing && effect.__lib_timing.id) || "";
      this.pending = false;
      this.replaceState = "active";
      this.onfinish = null;
      this.oncancel = null;
      this.onremove = null;
      this.ready = NativePromise.resolve(made);
      this.finished = settled.promise;
    }
    play() {
      var made = this;
      this.playState = "running";
      if (this.startTime === null) this.startTime = this.timeline ? this.timeline.currentTime : 0;
      setTimeout(function () { if (made.playState === "running") made.finish(); }, 0);
    }
    pause() { this.playState = "paused"; }
    reverse() { this.playbackRate = -this.playbackRate; }
    updatePlaybackRate(rate) { this.playbackRate = Number(rate); }
    persist() { this.replaceState = "persisted"; }
    commitStyles() {
      var eff = this.effect, el = eff && eff.target, frames = eff && eff.getKeyframes ? eff.getKeyframes() : null;
      var last = Array.isArray(frames) ? frames[frames.length - 1] : null;
      if (el && el.style && last) {
        Object.keys(last).forEach(function (name) { if (!/^(offset|easing|composite)$/.test(name)) el.style[name] = last[name]; });
      }
    }
    cancel() {
      this.playState = "idle";
      var event = new Event("cancel");
      if (this.oncancel) this.oncancel(event);
      this.dispatchEvent(event);
    }
    finish() {
      if (this.playState === "finished" || this.playState === "idle") return;
      this.playState = "finished";
      var eff = this.effect, el = eff && eff.target;
      var timing = eff && eff.getTiming ? eff.getTiming() : {};
      var fill = timing && timing.fill;
      var frames = eff && eff.getKeyframes ? eff.getKeyframes() : null;
      var last = Array.isArray(frames) ? frames[frames.length - 1] : null;
      if (el && el.style && last && (fill === "forwards" || fill === "both")) {
        Object.keys(last).forEach(function (name) { if (!/^(offset|easing|composite)$/.test(name)) el.style[name] = last[name]; });
      }
      this.__lib_settled.resolve(this);
      var event = new Event("finish");
      if (this.onfinish) this.onfinish(event);
      this.dispatchEvent(event);
    }
    get [Symbol.toStringTag]() { return "Animation"; }
  };
  hidden(global, { DocumentTimeline: DocumentTimeline, AnimationEffect: AnimationEffect, KeyframeEffect: KeyframeEffect, Animation: Animation });
  var animation = function (element, frames, options) {
    var anim = new Animation(new KeyframeEffect(element, frames, options), timeline);
    anim.play();
    return anim;
  };
  hidden(Element.prototype, {
    getAttributeNode(name) { name = String(name).toLowerCase(); return this.hasAttribute(name) ? attributeNode(this, name) : null; },
    getAttributeNodeNS(ns, name) { return this.getAttributeNode(name); },
    setAttributeNode(node) { var old = this.getAttributeNode(node.name); this.setAttribute(node.name, node.value); return old; },
    setAttributeNodeNS(node) { return this.setAttributeNode(node); },
    removeAttributeNode(node) { this.removeAttribute(node.name); return node; },
    webkitMatchesSelector(selector) { return this.matches(selector); },
    msMatchesSelector(selector) { return this.matches(selector); },
    getElementsByTagNameNS(_, name) { return this.getElementsByTagName(name); },
    getClientRects() { var rect = this.getBoundingClientRect(); return rect.width || rect.height ? [rect] : []; },
    checkVisibility() { return this.isConnected && this.getClientRects().length > 0 && getComputedStyle(this).visibility !== "hidden"; },
    animate(frames, options) { return animation(this, frames, typeof options === "number" ? { duration: options } : options); },
    getAnimations() { return []; },
    requestFullscreen() { return NativePromise.reject(new TypeError("Fullscreen request denied")); },
    setPointerCapture() {}, releasePointerCapture() {}, hasPointerCapture() { return false; }, requestPointerLock() {},
    getHTML() { return this.innerHTML; },
    setHTMLUnsafe(value) { this.innerHTML = value; },
    moveBefore(node, before) { this.insertBefore(node, before); }
  });
  hidden(HTMLElement.prototype, {
    showPopover() { this.__lib_popover = true; this.style.display = "block"; this.dispatchEvent(new ToggleEvent("toggle", { oldState: "closed", newState: "open" })); },
    hidePopover() { this.__lib_popover = false; this.style.display = ""; this.dispatchEvent(new ToggleEvent("toggle", { oldState: "open", newState: "closed" })); },
    togglePopover() { if (this.__lib_popover) this.hidePopover(); else this.showPopover(); return !!this.__lib_popover; },
    attachInternals() {
      var host = this;
      return {
        get shadowRoot() { return host.shadowRoot; }, get form() { return host.closest("form"); }, states: new Set(), labels: [],
        willValidate: true, validity: { valid: true }, validationMessage: "",
        setFormValue(value) { host.__lib_form_value = value; }, setValidity(flags) { this.validity = Object.assign({ valid: !Object.keys(flags || {}).length }, flags); },
        checkValidity() { return this.validity.valid; }, reportValidity() { return this.validity.valid; }
      };
    }
  });
  hidden(HTMLSlotElement.prototype, { assign() {} });
  accessor(SVGElement, "ownerSVGElement", function () { return this.parentElement ? this.parentElement.closest("svg") : null; });
  accessor(SVGElement, "viewportElement", function () { return this.ownerSVGElement; });
  if (global.SVGElement) {
    reflect([SVGElement], "tabIndex", number(0));
    each("width height x y", function (name) {
      accessor(SVGSVGElement, name, function () {
        var held = parseFloat(this.getAttribute(name)) || 0, length = { value: held, valueInSpecifiedUnits: held, unitType: 1 };
        return { baseVal: length, animVal: length };
      });
    });
    accessor(SVGSVGElement, "viewBox", function () {
      var box = (this.getAttribute("viewBox") || "0 0 0 0").split(/[\s,]+/).map(Number), rect = new DOMRect(box[0], box[1], box[2], box[3]);
      return { baseVal: rect, animVal: rect };
    });
    hidden(SVGElement.prototype, {
      getBBox() { var r = this.getBoundingClientRect(); return new DOMRect(0, 0, r.width, r.height); },
      getCTM() { return new DOMMatrix(); }, getScreenCTM() { return new DOMMatrix(); },
      getTotalLength() { return 0; }, getPointAtLength() { return new DOMPoint(); },
      getComputedTextLength() { return this.getBoundingClientRect().width; },
      createSVGPoint() { return new DOMPoint(); }, createSVGMatrix() { return new DOMMatrix(); }, createSVGRect() { return new DOMRect(); }
    });
  }
  missingCharacterData();
  function missingCharacterData() {
    var type = CharacterData.prototype;
    var add = function (members) { Object.keys(members).forEach(function (name) { if (type[name] === undefined) hidden(type, { [name]: members[name] }); }); };
    add({
      appendData(value) { this.data += value; }, deleteData(at, count) { this.data = this.data.slice(0, at) + this.data.slice(at + count); },
      insertData(at, value) { this.data = this.data.slice(0, at) + value + this.data.slice(at); },
      replaceData(at, count, value) { this.data = this.data.slice(0, at) + value + this.data.slice(at + count); },
      substringData(at, count) { return this.data.slice(at, at + count); },
      splitText(at) {
        var rest = document.createTextNode(this.data.slice(at));
        this.data = this.data.slice(0, at);
        if (this.parentNode) this.parentNode.insertBefore(rest, this.nextSibling);
        return rest;
      }
    });
  }

  // ---- Constructors that make elements -----------------------------------------------------
  global.Image = class Image extends HTMLImageElement {
    constructor(width, height) {
      var made = document.createElement("img");
      if (width !== undefined) made.setAttribute("width", width);
      if (height !== undefined) made.setAttribute("height", height);
      return made;
    }
  };
  global.Audio = class Audio extends HTMLAudioElement {
    constructor(src) { var made = document.createElement("audio"); made.preload = "auto"; if (src !== undefined) made.src = src; return made; }
  };
  global.Option = class Option extends HTMLOptionElement {
    constructor(label, value, defaultSelected, selected) {
      var made = document.createElement("option");
      if (label !== undefined) made.textContent = label;
      if (value !== undefined) made.setAttribute("value", value);
      if (defaultSelected) made.setAttribute("selected", "");
      if (selected !== undefined) made.selected = selected;
      return made;
    }
  };
  [Image, Audio, Option].forEach(function (type) { type.prototype = Object.getPrototypeOf(type).prototype; });

  // ---- DOMTokenList --------------------------------------------------------------------
  hidden(DOMTokenList.prototype, {
    entries() { return Array.from(this).entries(); },
    keys() { return Array.from(this).keys(); },
    values() { return Array.from(this)[Symbol.iterator](); },
    forEach(callback, self) { for (var at = 0; at < this.length; at++) callback.call(self, this[at], at, this); },
    [Symbol.iterator]() {
      var list = this, at = 0;
      return { next() { return at < list.length ? { value: list[at++], done: false } : { value: undefined, done: true }; }, [Symbol.iterator]() { return this; } };
    },
    get [Symbol.toStringTag]() { return "DOMTokenList"; }
  });

  // ---- Document ----------------------------------------------------------------------------
  var root = function (name, get, set) { accessor(Document, name, get, set); };
  each("images:img links:a[href],area[href] forms:form embeds:embed anchors:a[name] scripts:script", function (entry) {
    var at = entry.indexOf(":"), selector = entry.slice(at + 1);
    root(entry.slice(0, at), function () { return named(Array.from(this.querySelectorAll(selector))); });
  });
  root("plugins", function () { return this.embeds; });
  root("all", function () { return named(Array.from(this.querySelectorAll("*"))); });
  each("firstElementChild lastElementChild", function (name) { root(name, function () { return this.documentElement; }); });
  root("childElementCount", function () { return this.documentElement ? 1 : 0; });
  root("children", function () { return this.documentElement ? [this.documentElement] : []; });
  root("doctype", function () {
    if (this.compatMode !== "CSS1Compat") return null;
    return this.__lib_doctype || (this.__lib_doctype = Object.assign(Object.create(DocumentType.prototype), { name: "html", publicId: "", systemId: "", nodeType: 10, nodeName: "html", nodeValue: null, textContent: null, ownerDocument: this, childNodes: [], firstChild: null }));
  });
  root("childNodes", function () { return [this.doctype, this.documentElement].filter(Boolean); });
  root("firstChild", function () { return this.childNodes[0] || null; });
  root("lastChild", function () { return this.documentElement; });
  each("ownerDocument parentNode parentElement textContent nodeValue nextSibling previousSibling fullscreenElement pictureInPictureElement pointerLockElement", function (name) { root(name, function () { return null; }); });
  root("isConnected", function () { return true; });
  root("baseURI", function () {
    var base = this.querySelector("base[href]");
    try { return base ? new URL(base.getAttribute("href"), location.href).href : location.href; } catch (_) { return location.href; }
  });
  root("inputEncoding", function () { return this.characterSet; });
  root("contentType", function () { return "text/html"; });
  root("lastModified", function () {
    var now = new Date(), two = function (n) { return String(n).padStart(2, "0"); };
    return two(now.getMonth() + 1) + "/" + two(now.getDate()) + "/" + now.getFullYear() + " " + two(now.getHours()) + ":" + two(now.getMinutes()) + ":" + two(now.getSeconds());
  });
  root("scrollingElement", function () { return this.documentElement; });
  each("fullscreenEnabled pictureInPictureEnabled", function (name) { root(name, function () { return false; }); });
  root("dir", function () { return this.documentElement.dir; }, function (value) { this.documentElement.dir = value; });
  root("designMode", function () { return "off"; }, function () {});
  root("timeline", function () { return timeline; });
  var FontFace = class FontFace {
    constructor(family, source, descriptors) { Object.assign(this, { family: family, style: "normal", weight: "normal", stretch: "normal", unicodeRange: "U+0-10FFFF", display: "auto", status: "unloaded" }, descriptors); this.loaded = NativePromise.resolve(this); }
    load() { this.status = "loaded"; return NativePromise.resolve(this); }
  };
  global.FontFace = FontFace;
  var fonts = null;
  root("fonts", function () {
    if (fonts) return fonts;
    var faces = new Set();
    fonts = new EventTarget();
    Object.assign(fonts, {
      status: "loaded", onloading: null, onloadingdone: null, onloadingerror: null,
      add(face) { faces.add(face); return this; }, delete(face) { return faces.delete(face); }, clear() { faces.clear(); }, has(face) { return faces.has(face); },
      load() { return NativePromise.resolve([]); }, check() { return true; }, forEach(run) { faces.forEach(run); }, values() { return faces.values(); },
      [Symbol.iterator]() { return faces.values(); }
    });
    fonts.ready = NativePromise.resolve(fonts);
    Object.defineProperty(fonts, "size", { get() { return faces.size; } });
    return fonts;
  });
  hidden(Document.prototype, {
    getRootNode() { return this; },
    captureEvents() {}, releaseEvents() {},
    caretRangeFromPoint() { return null; }, caretPositionFromPoint() { return null; },
    getElementsByName(name) { name = String(name); return Array.from(this.querySelectorAll("[name]")).filter(function (node) { return node.getAttribute("name") === name; }); },
    getElementsByTagNameNS(_, name) { return this.getElementsByTagName(name); },
    elementFromPoint(x, y) { return this.elementsFromPoint(x, y)[0] || null; },
    elementsFromPoint(x, y) {
      if (x < 0 || y < 0 || x > global.innerWidth || y > global.innerHeight) return [];
      var out = [], walk = function (node) {
        var rect = node.getBoundingClientRect();
        if (x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom) {
          var style = getComputedStyle(node);
          if (style.pointerEvents !== "none" && style.visibility === "visible") out.unshift(node);
        }
        Array.from(node.children).forEach(walk);
      };
      walk(this.documentElement);
      return out;
    },
    createAttribute(name) { return attributeNode(null, String(name).toLowerCase()); },
    createAttributeNS(_, name) { return attributeNode(null, String(name)); },
    createCDATASection(value) { return this.createTextNode(value); },
    createProcessingInstruction(target, data) { return this.createComment("?" + target + " " + data + "?"); },
    open() { return this; },
    close() {},
    execCommand() { return false; }, queryCommandSupported() { return false; }, queryCommandEnabled() { return false; }, queryCommandState() { return false; },
    exitFullscreen() { return NativePromise.resolve(); }, exitPointerLock() {}, getAnimations() { return []; },
    hasStorageAccess() { return NativePromise.resolve(true); }, requestStorageAccess() { return NativePromise.resolve(); },
    startViewTransition(update) {
      var run = NativePromise.resolve(typeof update === "function" ? update() : undefined);
      return { updateCallbackDone: run, ready: run, finished: run, skipTransition() {}, types: new Set() };
    }
  });
  root("wasDiscarded", function () { return false; });
  root("timeline", function () { return timeline; });
  hidden(global, { HTMLDocument: Document });

  // ---- Fragments, shadow roots and text: what elements do natively -------------------------
  var fragmentOf = function (items) {
    if (items.length === 1 && items[0] instanceof Node) return items[0];
    var made = document.createDocumentFragment();
    items.forEach(function (item) { made.appendChild(item instanceof Node ? item : document.createTextNode(String(item))); });
    return made;
  };
  hidden(DocumentFragment.prototype, {
    append(...items) { this.appendChild(fragmentOf(items)); },
    prepend(...items) { this.insertBefore(fragmentOf(items), this.firstChild); },
    replaceChildren(...items) {
      while (this.firstChild) this.removeChild(this.firstChild);
      if (items.length) this.appendChild(fragmentOf(items));
    },
    getElementById(id) { return id ? this.querySelector("#" + CSS.escape(String(id))) : null; }
  });
  accessor(DocumentFragment, "childElementCount", function () { return this.children.length; });
  hidden(ShadowRoot.prototype, {
    elementFromPoint(x, y) { return this.elementsFromPoint(x, y)[0] || null; },
    elementsFromPoint(x, y) { var own = this; return document.elementsFromPoint(x, y).filter(function (node) { return node.getRootNode() === own; }); },
    getSelection() { return document.getSelection(); }, getAnimations() { return []; }
  });
  accessor(ShadowRoot, "styleSheets", function () { return Array.from(this.querySelectorAll("style")).map(function (style) { return style.sheet; }).filter(Boolean); });
  hidden(CharacterData.prototype, {
    before(...items) { if (this.parentNode) this.parentNode.insertBefore(fragmentOf(items), this); },
    after(...items) { if (this.parentNode) this.parentNode.insertBefore(fragmentOf(items), this.nextSibling); },
    replaceWith(...items) { if (this.parentNode) this.parentNode.replaceChild(fragmentOf(items), this); }
  });

  // ---- Lists that are arrays here ------------------------------------------------------------
  hidden(Array.prototype, {
    item(index) { return this[index] === undefined ? null : this[index]; },
    namedItem(name) { return this.find(function (node) { return node && node.getAttribute && (node.id === name || node.getAttribute("name") === name); }) || null; }
  });

  // ---- Constructed style sheets ---------------------------------------------------------------
  // Splits CSS text into its top-level rules.
  var rulesOf = function (css) {
    css = css.replace(/\/\*[\s\S]*?\*\//g, "");
    var rules = [], depth = 0, from = 0, quote = "";
    for (var i = 0; i < css.length; i++) {
      var c = css[i];
      if (quote) { if (c === "\\") i++; else if (c === quote) quote = ""; continue; }
      if (c === "\"" || c === "'") quote = c;
      else if (c === "{") depth++;
      else if ((c === "}" && --depth === 0) || (c === ";" && depth === 0)) {
        var rule = css.slice(from, i + 1).trim();
        if (rule && rule !== ";") rules.push(rule);
        from = i + 1;
      }
    }
    return rules;
  };
  var ruleType = function (head) {
    if (head[0] !== "@") return 1;
    var name = /^@(?:-\w+-)?([\w-]+)/.exec(head);
    return { import: 3, media: 4, "font-face": 5, page: 6, keyframes: 7, namespace: 10, supports: 12 }[name && name[1].toLowerCase()] || 0;
  };
  var backingDoc = null;
  var getBackingDoc = function () {
    return backingDoc || (backingDoc = document.implementation.createHTMLDocument(""));
  };
  var CSSStyleSheet = class CSSStyleSheet {
    constructor(options) {
      var doc = getBackingDoc();
      this.__lib_backing = doc.createElement("style");
      doc.head.appendChild(this.__lib_backing);
      var media = options && options.media ? String(options.media.mediaText || options.media) : "";
      if (media) this.__lib_backing.setAttribute("media", media);
      this.__lib_disabled = !!(options && options.disabled);
      this.__lib_uses = [];
      this.ownerNode = null; this.ownerRule = null; this.parentStyleSheet = null; this.href = null; this.title = null; this.type = "text/css";
    }
    get media() { return this.__lib_backing.sheet.media; }
    get disabled() { return this.__lib_disabled; }
    set disabled(v) {
      var next = !!v;
      if (next === this.__lib_disabled) return;
      this.__lib_disabled = next;
      this.__lib_sync_all();
    }
    get cssRules() { return this.__lib_backing.sheet.cssRules; }
    get rules() { return this.cssRules; }
    replaceSync(css) {
      var rules = rulesOf(String(css)).filter(function (rule) { return !/^@import/i.test(rule); });
      this.__lib_backing.textContent = rules.join("\n");
      this.__lib_sync_clones();
    }
    replace(css) { this.replaceSync(css); return NativePromise.resolve(this); }
    insertRule(rule, index) {
      var res = this.__lib_backing.sheet.insertRule(String(rule), index === undefined ? 0 : index);
      this.__lib_sync_clones();
      return res;
    }
    addRule(selector, body, index) {
      var res = this.__lib_backing.sheet.addRule(String(selector), String(body), index);
      this.__lib_sync_clones();
      return res;
    }
    deleteRule(index) {
      this.__lib_backing.sheet.deleteRule(index);
      this.__lib_sync_clones();
    }
    removeRule(index) { this.deleteRule(index || 0); }
    __lib_backing_css() {
      var rules = this.__lib_backing.sheet.cssRules;
      var out = [];
      for (var i = 0; i < rules.length; i++) out.push(rules[i].cssText);
      return out.join("\n");
    }
    __lib_sync_clones() {
      if (this.__lib_uses.length <= 1) return;
      var css = this.__lib_disabled ? "" : this.__lib_backing_css();
      var media = this.__lib_backing.getAttribute("media") || "";
      for (var i = 0; i < this.__lib_uses.length; i++) {
        var use = this.__lib_uses[i];
        if (use.style !== this.__lib_backing) {
          use.style.textContent = css;
          if (media) use.style.setAttribute("media", media);
          else use.style.removeAttribute("media");
        }
      }
    }
    __lib_sync_all() {
      if (this.__lib_disabled) {
        getBackingDoc().head.appendChild(this.__lib_backing);
        this.__lib_sync_clones();
      } else {
        for (var i = 0; i < this.__lib_uses.length; i++) {
          var use = this.__lib_uses[i];
          if (use.style === this.__lib_backing) {
            use.parent.appendChild(this.__lib_backing);
          }
        }
        this.__lib_sync_clones();
      }
    }
    get [Symbol.toStringTag]() { return "CSSStyleSheet"; }
  };
  hidden(global, { CSSStyleSheet: CSSStyleSheet, StyleSheet: class StyleSheet {}, StyleSheetList: class StyleSheetList {} });
  // A rule is known by its `type`.
  var ruleTypes = {
    CSSRule: null, CSSStyleRule: [1], CSSImportRule: [3], CSSMediaRule: [4], CSSFontFaceRule: [5],
    CSSKeyframesRule: [7], CSSKeyframeRule: [8], CSSSupportsRule: [12], CSSGroupingRule: [4, 12]
  };
  Object.keys(ruleTypes).forEach(function (name) {
    var types = ruleTypes[name];
    hidden(global, {
      [name]: class {
        static [Symbol.hasInstance](value) {
          return !!value && typeof value === "object" && typeof value.cssText === "string"
            && typeof value.type === "number" && (!types || types.includes(value.type));
        }
      }
    });
    Object.defineProperty(global[name], "name", { value: name, configurable: true });
  });
  hidden(global, { MediaList: class MediaList {} });
  // Each adopted sheet is kept as a `<style>` element at the end of the tree that adopts it.
  // The first adopter uses the sheet's own backing `<style>` directly so edits to its rules and
  // `media.mediaText` immediately affect the rendered document.
  var adopt = function (owner, parent, sheets) {
    var held = owner.__lib_adopted || [];
    held.forEach(function (entry) {
      entry.sheet.__lib_uses = entry.sheet.__lib_uses.filter(function (use) { return use.style !== entry.style; });
      if (entry.style === entry.sheet.__lib_backing) {
        getBackingDoc().head.appendChild(entry.style);
      } else if (entry.style.parentNode) {
        entry.style.parentNode.removeChild(entry.style);
      }
    });
    owner.__lib_adopted = sheets.map(function (sheet) {
      if (!(sheet instanceof CSSStyleSheet)) throw new TypeError("Failed to convert value to 'CSSStyleSheet'.");
      var usesBacking = !sheet.__lib_uses.some(function (use) { return use.style === sheet.__lib_backing; });
      var style;
      if (usesBacking) {
        style = sheet.__lib_backing;
        if (!sheet.__lib_disabled) parent.appendChild(style);
      } else {
        style = document.createElement("style");
        style.textContent = sheet.__lib_disabled ? "" : sheet.__lib_backing_css();
        var media = sheet.__lib_backing.getAttribute("media") || "";
        if (media) style.setAttribute("media", media);
        parent.appendChild(style);
      }
      sheet.__lib_uses.push({ parent: parent, style: style });
      return { sheet: sheet, style: style };
    });
  };
  [[Document, function (owner) { return owner.head || owner.documentElement; }], [ShadowRoot, function (owner) { return owner; }]].forEach(function (entry) {
    accessor(entry[0], "adoptedStyleSheets", function () {
      var owner = this, list = (this.__lib_adopted || []).map(function (held) { return held.sheet; });
      each("push unshift splice pop shift", function (name) {
        hidden(list, {
          [name](...args) {
            var copy = list.slice(), result = copy[name](...args);
            owner.adoptedStyleSheets = copy;
            Array.prototype[name].apply(list, args);
            return result;
          }
        });
      });
      return list;
    }, function (sheets) { adopt(this, entry[1](this), Array.from(sheets)); });
  });
  if (CSS.escape === undefined) {
    CSS.escape = function escape(value) {
      return String(value).replace(/^-?\d|^-$|[^\w\-\u0080-￿]/g, function (found) {
        var last = found[found.length - 1], lead = found.slice(0, -1);
        if (/\d/.test(last)) return lead + "\\" + last.charCodeAt(0).toString(16) + " ";
        return lead + "\\" + last;
      });
    };
  }
  each("px em rem percent:% vh vw s ms deg fr number:", function (entry) {
    var at = entry.split(":");
    if (CSS[at[0]] === undefined) CSS[at[0]] = function (value) { return { value: value, unit: at[0], toString() { return value + (at[1] === undefined ? at[0] : at[1]); } }; };
  });
  if (CSS.registerProperty === undefined) CSS.registerProperty = function () {};

  // ---- Ranges ----------------------------------------------------------------------------------
  var sizeOf = function (node) { return node.data !== undefined && node.nodeType !== 1 ? node.data.length : node.childNodes.length; };
  var indexOf = function (node) { return Array.from(node.parentNode.childNodes).indexOf(node); };
  var Range = class Range {
    constructor() { this.startContainer = this.endContainer = document; this.startOffset = this.endOffset = 0; }
    get collapsed() { return this.startContainer === this.endContainer && this.startOffset === this.endOffset; }
    get commonAncestorContainer() {
      var node = this.startContainer;
      while (node && node !== this.endContainer && !node.contains(this.endContainer)) node = node.parentNode;
      return node || document;
    }
    setStart(node, at) { this.startContainer = node; this.startOffset = at; if (this.__lib_order() > 0) this.setEnd(node, at); }
    setEnd(node, at) { this.endContainer = node; this.endOffset = at; if (this.__lib_order() > 0) this.setStart(node, at); }
    __lib_order() {
      if (this.startContainer === this.endContainer) return this.startOffset - this.endOffset;
      if (!this.startContainer.compareDocumentPosition || this.startContainer === document) return -1;
      return this.startContainer.compareDocumentPosition(this.endContainer) & 2 ? (this.endContainer.contains(this.startContainer) ? -1 : 1) : -1;
    }
    setStartBefore(node) { this.setStart(node.parentNode, indexOf(node)); }
    setStartAfter(node) { this.setStart(node.parentNode, indexOf(node) + 1); }
    setEndBefore(node) { this.setEnd(node.parentNode, indexOf(node)); }
    setEndAfter(node) { this.setEnd(node.parentNode, indexOf(node) + 1); }
    selectNode(node) { this.setStartBefore(node); this.setEndAfter(node); }
    selectNodeContents(node) { this.startContainer = this.endContainer = node; this.startOffset = 0; this.endOffset = sizeOf(node); }
    collapse(toStart) { if (toStart) { this.endContainer = this.startContainer; this.endOffset = this.startOffset; } else { this.startContainer = this.endContainer; this.startOffset = this.endOffset; } }
    cloneRange() { var made = new Range(); ["startContainer", "startOffset", "endContainer", "endOffset"].forEach((name) => { made[name] = this[name]; }); return made; }
    detach() {}
    // Splits the text at both ends, so the range covers whole children of one parent.
    __lib_nodes() {
      var start = this.startContainer, end = this.endContainer;
      if (start === end && start.nodeType === 3) {
        var middle = start.splitText(this.startOffset);
        if (middle.data.length > this.endOffset - this.startOffset) middle.splitText(this.endOffset - this.startOffset);
        this.setStartBefore(middle); this.setEndAfter(middle);
        return [middle];
      }
      var common = this.commonAncestorContainer, children = Array.from(common.childNodes);
      var first = start === common ? this.startOffset : children.findIndex(function (child) { return child.contains(start); });
      var last = end === common ? this.endOffset : children.findIndex(function (child) { return child.contains(end); }) + 1;
      return children.slice(first, last);
    }
    cloneContents() { var out = document.createDocumentFragment(); if (!this.collapsed) this.cloneRange().__lib_nodes().forEach(function (node) { out.appendChild(node.cloneNode(true)); }); return out; }
    extractContents() { var out = document.createDocumentFragment(); if (!this.collapsed) { this.__lib_nodes().forEach(function (node) { out.appendChild(node); }); this.collapse(true); } return out; }
    deleteContents() { this.extractContents(); }
    insertNode(node) {
      if (this.startContainer.nodeType === 3) { var rest = this.startContainer.splitText(this.startOffset); rest.parentNode.insertBefore(node, rest); }
      else this.startContainer.insertBefore(node, this.startContainer.childNodes[this.startOffset] || null);
    }
    surroundContents(wrapper) { var held = this.extractContents(); this.insertNode(wrapper); wrapper.appendChild(held); }
    createContextualFragment(markup) {
      var holder = document.createElement("template");
      holder.innerHTML = String(markup);
      // Scripts made from markup do not run; a fragment for insertion needs ones that do.
      Array.from(holder.content.querySelectorAll("script")).forEach(function (old) {
        var made = document.createElement("script");
        old.getAttributeNames().forEach(function (name) { made.setAttribute(name, old.getAttribute(name)); });
        made.textContent = old.textContent;
        old.parentNode.replaceChild(made, old);
      });
      return holder.content;
    }
    getBoundingClientRect() { var node = this.startContainer; node = node.nodeType === 1 ? node.childNodes[this.startOffset] || node : node.parentElement; return node && node.getBoundingClientRect ? node.getBoundingClientRect() : new DOMRect(); }
    getClientRects() { var rect = this.getBoundingClientRect(); return rect.width || rect.height ? [rect] : []; }
    isPointInRange(node) { return this.intersectsNode(node); }
    intersectsNode(node) { return this.commonAncestorContainer.contains(node); }
    compareBoundaryPoints(_, other) { return this.startContainer === other.startContainer ? Math.sign(this.startOffset - other.startOffset) : this.startContainer.compareDocumentPosition(other.startContainer) & 2 ? 1 : -1; }
    toString() {
      if (this.startContainer === this.endContainer && this.startContainer.nodeType === 3) return this.startContainer.data.slice(this.startOffset, this.endOffset);
      return this.collapsed ? "" : this.cloneContents().textContent;
    }
    get [Symbol.toStringTag]() { return "Range"; }
  };
  hidden(Range, { START_TO_START: 0, START_TO_END: 1, END_TO_END: 2, END_TO_START: 3 });
  hidden(global, { Range: Range, StaticRange: class StaticRange { constructor(init) { Object.assign(this, init); } } });
  hidden(Document.prototype, { createRange() { return new Range(); } });
  var plainEvent = document.createEvent;
  hidden(Document.prototype, {
    createEvent(type) { return /^mouseevents?$/i.test(type) ? new MouseEvent("") : plainEvent.call(this, type); }
  });

  hidden(global, {
    XMLSerializer: class XMLSerializer {
      serializeToString(node) { return node.nodeType === 9 ? "<!DOCTYPE html>" + node.documentElement.outerHTML : node.nodeType === 1 ? node.outerHTML : markup(node); }
    },
    DataTransfer: class DataTransfer {
      constructor() { this.__lib_data = new Map(); this.dropEffect = "none"; this.effectAllowed = "none"; this.files = []; this.items = []; }
      get types() { return [...this.__lib_data.keys()]; }
      getData(type) { return this.__lib_data.get(type) || ""; }
      setData(type, value) { this.__lib_data.set(type, String(value)); }
      clearData(type) { if (type === undefined) this.__lib_data.clear(); else this.__lib_data.delete(type); }
      setDragImage() {}
    },
    CSSStyleValue: class CSSStyleValue {},
    ValidityState: class ValidityState {}, FileList: class FileList {}, HTMLAllCollection: class HTMLAllCollection {},
    TreeWalker: class TreeWalker {}, NodeIterator: class NodeIterator {}
  });
})(globalThis);
