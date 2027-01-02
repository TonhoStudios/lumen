//! Tests of web platform behavior that sites and the libraries they load depend on.
use lumen_dom::Document;
use lumen_limits::ResourceLimits;

use crate::{ScriptContext, ScriptValue};

/// The value of `source` as text, in a page with an `html`, a `head` and a `body`.
fn run(source: &str) -> String {
    let limits = ResourceLimits::browsing();
    let mut doc = Document::new(limits);
    let root = doc.root();
    let html = doc.create_element("html", &[]).unwrap();
    doc.append_child(root, html).unwrap();
    for tag in ["head", "body"] {
        let child = doc.create_element(tag, &[]).unwrap();
        doc.append_child(html, child).unwrap();
    }
    let mut ctx = ScriptContext::new(limits);
    ctx.set_location_href("https://example.com/app/page.html");
    match ctx.eval_script(&mut doc, source) {
        Ok(ScriptValue::String(text)) => text.to_string(),
        Ok(other) => format!("{other:?}"),
        Err(err) => format!("error: {}", err.message),
    }
}

#[test]
fn data_transfer_keeps_text_and_file_lists_in_sync() {
    let value = run(
        r#"const d = new DataTransfer(), list = d.items, files = d.files;
        d.setData('Text', 'first');
        const item = list[0], f = new File(['a'], 'a.txt', {type:'text/plain'});
        const added = list.add(f);
        d.setData('TEXT/PLAIN', 'second');
        let out = [list instanceof DataTransferItemList, item instanceof DataTransferItem,
          files instanceof FileList, d.types.join('/'), d.getData('text'), item.getAsFile(),
          added.kind, added.type, added.getAsFile() === f, files[0] === f, files.item(1) === null];
        d.clearData();
        out.push(d.types.join(), list.length, list[0] === added, files.item(0) === f, item.kind);
        list.remove(40);
        list.remove(0);
        out.push(files.length, list.length, added.getAsFile() === null);
        out.join('|');"#,
    );
    assert_eq!(value, "true|true|true|text/plain/Files|second||file|text/plain|true|true|true|Files|1|true|true||0|0|true");
}

#[test]
fn data_transfer_rejects_invalid_items_and_reads_uri_lists() {
    let value = run(r#"let d = new DataTransfer(), out = [];
        d.setData('url', '#comment\r\nhttps://example.org/a\r\nhttps://example.org/b');
        out.push(d.getData('URL'), d.types[0]);
        try { d.items.add('other', 'TEXT/URI-LIST'); } catch (e) { out.push(e.name); }
        try { d.items.add('no type'); } catch (e) { out.push(e.name); }
        try { new DataTransferItem(); } catch (e) { out.push(e.name); }
        out.push(d.items.length);
        d.items.clear(); out.push(d.items.length, d.types.length);
        out.join('|');"#);
    assert_eq!(
        value,
        "https://example.org/a|text/uri-list|NotSupportedError|TypeError|TypeError|1|0|0"
    );
}

#[test]
fn data_transfer_text_callback_runs_as_a_task_with_a_snapshot() {
    let limits = ResourceLimits::browsing();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let value = ctx
        .eval_script(
            &mut doc,
            "var result = 'pending'; const d = new DataTransfer(); \
         d.items.add('message', 'text/plain').getAsString(s => result = s); \
         d.items.clear(); result;",
        )
        .unwrap();
    assert_eq!(value, ScriptValue::String("pending".into()));
    ctx.tick_timers(&mut doc, 16).unwrap();
    assert_eq!(
        ctx.eval_script(&mut doc, "result").unwrap(),
        ScriptValue::String("message".into())
    );
}

#[test]
fn instances_keep_the_prototype_they_were_made_with() {
    // The `Object.create` of old libraries: one function, a new prototype for each object.
    let value = run(
        "function F() {} function make(proto) { F.prototype = proto; return new F(); } \
         var base = { read: function () { return this.q; } }; \
         var a = make(base); a.q = 1; var b = make(a); b.q = 2; var c = make(b); \
         [a.read(), b.read(), c.read(), a instanceof F, c instanceof F, \
          Object.getPrototypeOf(c) === b].join()",
    );
    assert_eq!(value, "1,2,2,false,true,true");
}

#[test]
fn an_instance_can_be_a_prototype() {
    let value = run(
        "function Base() { this.k = 1; } Base.prototype.m = function () { return this.k; }; \
         function Sub() {} Sub.prototype = new Base(); Sub.prototype.constructor = Sub; \
         Sub.prototype.later = 'live'; \
         function Linked() {} Linked.prototype = Object.create(new Sub()); \
         var s = new Sub(), l = new Linked(); \
         [s.m(), s.later, s instanceof Sub, s instanceof Base, s.constructor === Sub, \
          s.hasOwnProperty('k'), l.m(), l instanceof Base, l instanceof Sub].join()",
    );
    assert_eq!(value, "1,live,true,true,true,false,1,true,true");
}

#[test]
fn long_prototype_chains_end_without_exhausting_the_stack() {
    let value = run("var last = {}; for (var i = 0; i < 3000; i++) { \
           var F = function () {}; F.prototype = Object.create(last); last = new F(); } \
         String(last.missing)");
    assert_eq!(value, "undefined");
}

#[test]
fn a_page_can_wrap_native_methods() {
    let value = run("var log = []; \
         [[Map, 'get'], [Storage, 'getItem'], [DOMTokenList, 'contains'], [URLSearchParams, 'get']].forEach(function (entry) { \
           var proto = entry[0].prototype, name = entry[1], original = proto[name]; \
           proto[name] = function () { log.push(name); return original.apply(this, arguments); }; }); \
         localStorage.setItem('a', '1'); document.body.className = 'x'; \
         [new Map([[1, 2]]).get(1), localStorage.getItem('a'), document.body.classList.contains('x'), \
          new URLSearchParams('q=3').get('q'), log.join('+')].join()");
    assert_eq!(value, "2,1,true,3,get+getItem+contains+get");
}

#[test]
fn class_list_is_a_token_list() {
    let value = run("var list = document.createElement('p').classList; list.add('a', 'b', 'a'); \
         var forced = [list.toggle('c', false), list.toggle('a', true), list.toggle('d', true), list.toggle('b')]; \
         [list == 'a d', String(list), 'add' in list, [...list].join('+'), list.length, forced.join('+')].join()");
    assert_eq!(value, "true,a d,true,a+d,2,false+true+true+false");
}

#[test]
fn urls_follow_the_standard() {
    let value = run("var url = new URL('b?a=1&b=2&c=3', 'https://user@тест/x/'), seen = ''; \
         url.pathname = 'c d'; url.hash = 'é'; \
         url.searchParams.forEach(function (value, key) { url.searchParams.delete('b'); seen += key + value; }); \
         [url.href, seen, url.username, url.host, JSON.stringify({ url: url }) === '{\"url\":\"' + url.href + '\"}', \
          URL.canParse('javascript:void 0'), URL.canParse('/relative')].join()");
    assert_eq!(
        value,
        "https://user@xn--e1aybc/c%20d?a=1&c=3#%C3%A9,a1c3,user,xn--e1aybc,true,false,false"
    );
}

#[test]
fn made_documents_are_apart_from_the_page() {
    let value = run("document.body.innerHTML = '<p>page</p>'; \
         var made = document.implementation.createHTMLDocument('t'); made.body.innerHTML = '<b>made</b>'; \
         var parsed = new DOMParser().parseFromString('<title>T</title><i id=x>parsed</i>', 'text/html'); \
         var bad = new DOMParser().parseFromString('<a><b></a>', 'text/xml'); \
         [document.body.textContent, made.body.textContent, made.title, parsed.title, \
          parsed.getElementById('x').textContent, parsed instanceof Document, \
          bad.getElementsByTagName('parsererror').length > 0].join()");
    assert_eq!(value, "page,made,t,T,parsed,true,true");
}

#[test]
fn invalid_selectors_throw_syntax_errors() {
    let value = run("var names = ['a[', ':unknown-thing(x)', ''].map(function (selector) { \
           try { document.querySelector(selector); return 'none'; } catch (error) { return error.name; } }); \
         document.body.innerHTML = '<ul><li><ul><li id=in></li></ul></li></ul>'; \
         names.concat(document.body.querySelectorAll(':scope > ul > li').length).join()");
    assert_eq!(value, "SyntaxError,SyntaxError,SyntaxError,1");
}

#[test]
fn defining_a_global_without_a_value_keeps_it() {
    let value = run(
        "window.kept = 5; Object.defineProperty(window, 'kept', { writable: false }); String(kept)",
    );
    assert_eq!(value, "5");
}

#[test]
fn classes_inherit_the_static_methods_of_built_ins() {
    let value = run("class List extends Array { sum() { return this.reduce((a, b) => a + b, 0); } } \
         class Later extends Promise {} class Day extends Date {} \
         [List.from([1, 2]).sum(), List.of(3, 4).sum(), List.isArray([]), \
          Later.resolve(1) instanceof Later, typeof Later.all, typeof Day.now, String(new List())].join()");
    assert_eq!(value, "3,7,true,true,function,function,");
}

#[test]
fn media_track_lists_are_empty_iterable_event_targets() {
    // Video players walk `textTracks` with `for...of` and listen for `change` on it.
    let value = run(
        "var v = document.createElement('video'), seen = 0, heard = 0; \
         for (var t of v.textTracks) seen++; \
         v.textTracks.addEventListener('change', function () { heard++; }); \
         v.textTracks.dispatchEvent(new Event('change')); \
         [seen, heard, v.textTracks.length, v.textTracks === v.textTracks, \
          v.audioTracks.getTrackById('a'), Array.from(v.videoTracks).length].join()",
    );
    assert_eq!(value, "0,1,0,true,,0");
}

#[test]
fn track_element_exposes_text_track_with_cues() {
    let value = run("var el = document.createElement('track'); \
         el.kind = 'captions'; el.label = 'English'; el.srclang = 'en'; \
         var t = el.track; \
         [t === el.track, t.kind, t.label, t.language, t.mode, \
          t.cues.length, t.cues.getCueById('c1'), Array.from(t.cues).length, \
          t.activeCues.length, el.readyState, HTMLTrackElement.NONE].join(',')");
    assert_eq!(value, "true,captions,English,en,disabled,0,,0,0,0,0");
}

#[test]
fn with_statement_respects_proxy_has_trap_and_unscopables() {
    let value = run(
        "var backing = { openCategory: 'cloud', count: 1, hidden: 'no' }; \
         var scope = new Proxy({}, { \
           has: function (_, k) { return k in backing; }, \
           get: function (_, k) { return k === Symbol.unscopables ? { hidden: true } : backing[k]; }, \
           set: function (_, k, v) { backing[k] = v; return true; } \
         }); \
         var hidden = 'outer'; \
         var seen, seenHidden, seenTypeof; \
         with (scope) { \
           seen = openCategory; \
           count = count + 4; \
           seenHidden = hidden; \
           seenTypeof = typeof openCategory; \
         } \
         [seen, backing.count, seenHidden, seenTypeof].join(',')",
    );
    assert_eq!(value, "cloud,5,outer,string");
}

#[test]
fn async_and_generator_function_constructors_keep_their_kind() {
    let value = run(
        "var AsyncFunction = Object.getPrototypeOf(async function () {}).constructor; \
         var GeneratorFunction = Object.getPrototypeOf(function* () {}).constructor; \
         var AsyncGeneratorFunction = Object.getPrototypeOf(async function* () {}).constructor; \
         var af = new AsyncFunction('x', 'return await Promise.resolve(x + 1);'); \
         var gf = new GeneratorFunction('x', 'yield x; yield x + 1;'); \
         var p = af(41); \
         var gen = gf(10); \
         [AsyncFunction.name, GeneratorFunction.name, AsyncGeneratorFunction.name, \
          typeof p.then, typeof p.catch, af instanceof Function, af instanceof AsyncFunction, \
          gen.next().value, gen.next().value, \
          Object.getPrototypeOf(AsyncFunction.prototype) === Function.prototype].join(',')",
    );
    assert_eq!(
        value,
        "AsyncFunction,GeneratorFunction,AsyncGeneratorFunction,function,function,true,true,10,11,true"
    );
}

#[test]
fn document_object_methods_and_parsed_document_call_receivers_work() {
    let value = run(
        "var parsed = new DOMParser().parseFromString('<p><span>hi</span></p>', 'text/html'); \
         var spans = Document.prototype.getElementsByTagName.call(parsed, 'span'); \
         var q = Document.prototype.querySelector.call(parsed, 'span'); \
         [document.toString(), document.valueOf() === document, \
          spans.length, spans[0].textContent, q.textContent].join(',')",
    );
    assert_eq!(value, "[object HTMLDocument],true,1,hi,hi");
}

#[test]
fn data_url_es_modules_can_be_imported_statically_and_dynamically() {
    let limits = ResourceLimits::browsing();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let value = ctx
        .eval_module(
            &mut doc,
            r#"
            import { a } from "data:text/javascript,export%20const%20a%20%3D%2040%3B";
            const dyn = await import("data:text/javascript;base64,ZXhwb3J0IGNvbnN0IGIgPSAyOw==");
            globalThis.__dataModResult = a + dyn.b;
            "#,
            Some("https://example.test/app.js"),
        )
        .unwrap();
    let _ = value;
    ctx.drain_microtasks(&mut doc).unwrap();
    let result = ctx
        .eval_script(&mut doc, "String(__dataModResult)")
        .unwrap();
    assert_eq!(result, ScriptValue::String("42".into()));
}

#[test]
fn global_dispatch_event_and_iterable_inline_style_work() {
    let value = run("var heard = 0; \
         addEventListener('ping', function (e) { heard += e.detail; }); \
         dispatchEvent(new CustomEvent('ping', { detail: 7 })); \
         var el = document.createElement('div'); \
         el.setAttribute('style', 'color: red; --accent: blue; font-size: 12px'); \
         var list = Array.from(el.style); \
         [heard, el.style.length, el.style[0], el.style[1], list.join('|')].join(',')");
    assert_eq!(value, "7,3,color,--accent,color|--accent|font-size");
}

#[test]
fn canvas_measure_text_performance_measure_and_direct_iterator_helpers_work() {
    let value = run(
        "var c = document.createElement('canvas').getContext('2d'); \
         var m = c.measureText('hello'); \
         var mk = performance.mark('a'); \
         var ms = performance.measure('b', 'a'); \
         var n = 0; \
         var plainIter = { next: function () { return n < 3 ? { value: ++n, done: false } : { value: undefined, done: true }; } }; \
         var doubled = Iterator.prototype.map.call(plainIter, function (x) { return x * 2; }).toArray(); \
         [m.width > 0, mk.entryType, mk.name, ms.entryType, typeof ms.duration, doubled.join('|')].join(',')",
    );
    assert_eq!(value, "true,mark,a,measure,number,2|4|6");
}

#[test]
fn regexp_d_flag_indices_and_navigation_timing_entry_work() {
    let value = run("var re = /(?<word>[a-z]+)(\\d+)?/d; \
         var m = re.exec('  foo12!'); \
         var nav = performance.getEntriesByType('navigation'); \
         [m.indices[0].join(':'), m.indices[1].join(':'), m.indices[2].join(':'), \
          m.indices.groups.word.join(':'), /foo/.exec('foo').indices === undefined, \
          nav.length, nav[0].entryType, typeof nav[0].domContentLoadedEventStart].join(',')");
    assert_eq!(value, "2:7,2:5,5:7,2:5,true,1,navigation,number");
}

#[test]
fn for_in_on_null_prototype_storage_method_properties_and_perf_entry_to_json_work() {
    let value = run(
        "var n = Object.create(null); n.a = 1; n.b = 2; \
         var keys = []; for (var k in n) keys.push(k); \
         function iterNull(o) { var out = []; for (var k in o) out.push(k); return out.join(':'); } \
         var hot = ''; for (var i = 0; i < 20; i++) hot = iterNull(n); \
         var stOk = typeof localStorage.getItem === 'function' && typeof localStorage['setItem'] === 'function'; \
         localStorage['setItem'].apply(localStorage, ['k', 'v']); \
         var stVal = localStorage['getItem'].apply(localStorage, ['k']); \
         var nav = performance.getEntriesByType('navigation')[0]; \
         var navJson = JSON.stringify(nav.toJSON()); \
         var mk = performance.mark('m1'); \
         var ev = new CustomEvent(undefined); \
         [keys.join(':'), hot, stOk, stVal, typeof nav.toJSON, navJson.indexOf('\"entryType\":\"navigation\"') >= 0, \
          mk.toJSON().name, ev.type].join(',')",
    );
    assert_eq!(value, "a:b,a:b,true,v,function,true,m1,undefined");
}

#[test]
fn performance_timing_highlight_xpath_constructors_and_connection_work() {
    let value = run(
        "var t = performance.timing; \
         var h = new Highlight(document.createRange()); \
         CSS.highlights.set('search', h); \
         var xp = new XPathEvaluator().evaluate('//div', document, null, XPathResult.ORDERED_NODE_SNAPSHOT_TYPE, null); \
         var tc = new TaskController({ priority: 'background' }); \
         tc.setPriority('user-blocking'); \
         var u = new SpeechSynthesisUtterance('hi'); \
         var oc = new OffscreenCanvas(10, 20); \
         var ci = new ClipboardItem({ 'text/plain': new Blob(['x']) }); \
         var heard = 0; \
         navigator.connection.addEventListener('change', function () { heard++; }); \
         navigator.connection.dispatchEvent(new Event('change')); \
         [typeof t.domainLookupStart, typeof t.domInteractive, typeof t.loadEventEnd, \
          h.size, CSS.highlights.get('search') === h, xp.snapshotLength, XPathResult.FIRST_ORDERED_NODE_TYPE, \
          tc.signal.priority, u.text, oc.width, ci.types[0], navigator.connection.effectiveType, heard].join(',')",
    );
    assert_eq!(
        value,
        "number,number,number,1,true,0,9,user-blocking,hi,10,text/plain,4g,1"
    );
}

#[test]
fn function_object_prototype_builtin_static_inheritance_and_canvas2d_work() {
    let value = run(
        "class Base { freeze() { return 'frozen:' + this.tag; } } \
         var proto = new Base(); \
         var fn = function () { return 'called'; }; \
         fn.tag = 'ok'; \
         Object.setPrototypeOf(fn, proto); \
         class SubPromise extends Promise {} \
         class SubObj extends Object {} \
         var c = document.createElement('canvas'); \
         var ctx = c.getContext('2d'); \
         ctx.save(); ctx.translate(1, 2); ctx.scale(2, 2); ctx.rotate(0.5); \
         var tf = ctx.getTransform(); \
         ctx.rect(0, 0, 10, 10); ctx.closePath(); \
         ctx.drawImage(c, 0, 0, 10, 10); \
         var badDraw = false; try { ctx.drawImage(c); } catch (e) { badDraw = e instanceof TypeError; } \
         var grad = ctx.createLinearGradient(0, 0, 10, 10); grad.addColorStop(0, 'red'); \
         var img = ctx.createImageData(4, 3); \
         ctx.putImageData(img, 0, 0); \
         ctx.restore(); \
         [fn(), Object.getPrototypeOf(fn) === proto, fn.freeze(), \
          typeof SubPromise.allSettled, typeof SubPromise.resolve, typeof SubObj.freeze, \
          tf.a, img.width, img.height, ctx.isPointInPath(1, 1), badDraw].join(',')",
    );
    assert_eq!(
        value,
        "called,true,frozen:ok,function,function,function,1,4,3,false,true"
    );
}

#[test]
fn nested_callable_proxy_native_promise_capture_and_bytecode_features_work() {
    let value = run("var inner = new Proxy(function () { return 'raw'; }, { \
           apply(t, thisArg, args) { return 'proxied:' + args[0]; } \
         }); \
         var outer = new Proxy({}, { get(t, p) { return p === 'pubads' ? inner : undefined; } }); \
         var proxyRes = outer.pubads(42); \
         var origPromise = Promise; \
         Promise = function FakePromise(fn) { return new origPromise(fn); }; \
         var rs = new ReadableStream({ start(c) { c.enqueue('hi'); c.close(); } }); \
         var anim = document.createElement('div').animate([], { duration: 10 }); \
         Promise = origPromise; \
         function hot(base, k, maybe) { \
           var o = { ...base, [k]: 9, extra: 1, rm: 2 }; \
           delete o.extra; \
           delete o['rm']; \
           var m1 = maybe?.add(3); \
           var m2 = maybe?.['add'](4); \
           return [o.a, o[k], 'extra' in o, 'rm' in o, m1, m2].join(':'); \
         } \
         var helper = { add(x) { return x + 10; } }; \
         var last = ''; \
         for (var i = 0; i < 40; i++) { last = hot({ a: 1 }, 'b', i % 2 === 0 ? helper : null); } \
         var hit = hot({ a: 1 }, 'b', helper); \
         [proxyRes, typeof rs.getReader, anim.playState, last, hit].join('|')");
    assert_eq!(
        value,
        "proxied:42|function|running|1:9:false:false::|1:9:false:false:13:14"
    );
}

#[test]
fn match_all_invokes_regexp_prototype_flags_getter() {
    let value = run("Object.defineProperty(RegExp.prototype, 'flags', { \
           configurable: true, \
           get() { return (this.global ? 'g' : '') + (this.ignoreCase ? 'i' : ''); } \
         }); \
         Array.from('a1b2'.matchAll(/\\d/g), function (m) { return m[0]; }).join(',')");
    assert_eq!(value, "1,2");
}

#[test]
fn idb_request_inherits_idb_open_db_request_and_event_target() {
    let value = run(
        "var req = indexedDB.open('db', 1); \
         var heard = 0; \
         req.addEventListener('ping', function () { heard++; }); \
         req.dispatchEvent(new Event('ping')); \
         [req instanceof IDBOpenDBRequest, req instanceof IDBRequest, req instanceof EventTarget, heard].join(',')",
    );
    assert_eq!(value, "true,true,true,1");
}
