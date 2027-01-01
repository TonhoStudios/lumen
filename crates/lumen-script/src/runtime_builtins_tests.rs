//! Tests for runtime built-ins current application bundles expect: `crypto`, `BigInt`,
//! `Set.prototype.entries`, `document.currentScript` and `XMLHttpRequest`.
use lumen_dom::Document;
use lumen_limits::ResourceLimits;

use crate::{ScriptContext, ScriptValue};

fn run(source: &str) -> ScriptValue {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.eval_script(&mut doc, source).unwrap()
}

fn text(value: &str) -> ScriptValue {
    ScriptValue::String(value.to_string().into())
}

#[test]
fn get_random_values_fills_integer_typed_arrays_within_their_width() {
    let value = run(
        "var a = new Uint8Array(64); var r = crypto.getRandomValues(a); \
         var b = window.crypto.getRandomValues(new Uint32Array(16)); \
         var okA = a.every(function (x) { return x >= 0 && x < 256 && x === Math.floor(x); }); \
         var okB = b.every(function (x) { return x >= 0 && x < 4294967296; }); \
         var distinct = new Set(b).size > 1; \
         [r === a, okA, okB, distinct].join();",
    );
    assert_eq!(value, text("true,true,true,true"));
}

#[test]
fn get_random_values_rejects_float_arrays_and_plain_values() {
    let value = run("var out = []; \
         try { crypto.getRandomValues(new Float64Array(2)); out.push('no'); } \
         catch (e) { out.push('float'); } \
         try { crypto.getRandomValues(5); out.push('no'); } catch (e) { out.push('number'); } \
         out.join();");
    assert_eq!(value, text("float,number"));
}

#[test]
fn random_uuid_is_a_version_4_uuid() {
    let value = run("var u = crypto.randomUUID(); \
         [/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(u), \
          u !== crypto.randomUUID()].join();");
    assert_eq!(value, text("true,true"));
}

#[test]
fn bigint_approximates_integers_and_rejects_fractions() {
    let value = run(
        "var out = [typeof BigInt, BigInt(42), BigInt('17'), BigInt(true)]; \
         try { BigInt(1.5); out.push('no'); } catch (e) { out.push(e.name); } \
         out.join();",
    );
    assert_eq!(value, text("function,42,17,1,RangeError"));
}

#[test]
fn set_entries_yields_value_pairs() {
    let value = run("var s = new Set(['a', 'b']); var out = []; \
         for (var e of s.entries()) out.push(e[0] + e[1]); out.join();");
    assert_eq!(value, text("aa,bb"));
}

#[test]
fn current_script_is_the_running_element_and_null_afterwards() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.eval_script(
        &mut doc,
        "var s = document.createElement('script'); s.setAttribute('src', '/app/main.js'); \
         document.appendChild(s);",
    )
    .unwrap();
    let element = doc.elements_by_tag_name("script")[0];
    ctx.set_current_script_element(Some(element));
    let during = ctx
        .eval_script(
            &mut doc,
            "document.currentScript === s && document.currentScript.getAttribute('src')",
        )
        .unwrap();
    ctx.set_current_script_element(None);
    let after = ctx
        .eval_script(&mut doc, "document.currentScript === null")
        .unwrap();
    assert_eq!(during, text("/app/main.js"));
    assert_eq!(after, ScriptValue::Bool(true));
}

#[test]
fn inserted_scripts_run_once_after_the_inserting_script() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.eval_script(
        &mut doc,
        "window.log = []; \
         var inline = document.createElement('script'); \
         inline.textContent = 'log.push(\"inline:\" + (document.currentScript === inline));'; \
         document.appendChild(inline); \
         var data = document.createElement('script'); \
         data.src = 'data:text/javascript;base64,' + btoa('log.push(\"data\")'); \
         data.onload = function () { log.push('onload'); }; \
         data.addEventListener('load', function () { log.push('load'); }); \
         document.appendChild(data); \
         var json = document.createElement('script'); json.type = 'application/json'; \
         json.textContent = 'log.push(\"json\")'; document.appendChild(json); \
         var detached = document.createElement('script'); \
         detached.textContent = 'log.push(\"detached\")'; \
         log.push('end');",
    )
    .unwrap();
    let first = ctx.eval_script(&mut doc, "log.join()").unwrap();
    ctx.eval_script(&mut doc, "document.appendChild(inline); log.push('moved');")
        .unwrap();
    let second = ctx.eval_script(&mut doc, "log.join()").unwrap();
    assert_eq!(first, text("end,inline:true,data,onload,load"));
    assert_eq!(second, text("end,inline:true,data,onload,load,moved"));
}

#[test]
fn an_inserted_script_that_cannot_load_fires_error() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.eval_script(
        &mut doc,
        "window.log = []; var s = document.createElement('script'); \
         s.src = 'https://example.com/chunk.js'; \
         s.onerror = function (e) { log.push('error:' + e.type); }; \
         document.appendChild(s);",
    )
    .unwrap();
    let value = ctx.eval_script(&mut doc, "log.join()").unwrap();
    assert_eq!(value, text("error:error"));
}

#[test]
fn messages_posted_while_timers_run_wait_for_the_next_tick() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    // A port that posts to itself from its own handler, as schedulers do while they have work.
    ctx.eval_script(
        &mut doc,
        "window.count = 0; var ch = new MessageChannel(); \
         ch.port1.onmessage = function () { count++; ch.port2.postMessage(0); }; \
         ch.port2.postMessage(0);",
    )
    .unwrap();
    assert_eq!(ctx.tick_timers(&mut doc, 0).unwrap(), 1);
    assert_eq!(ctx.tick_timers(&mut doc, 16).unwrap(), 1);
    assert_eq!(
        ctx.eval_script(&mut doc, "count").unwrap(),
        ScriptValue::Number(2.0)
    );
    assert_eq!(ctx.pending_timer_count(), 1);
}

#[test]
fn message_channel_ports_deliver_messages_as_tasks() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.eval_script(
        &mut doc,
        "window.log = []; var ch = new MessageChannel(); \
         ch.port1.onmessage = function (e) { log.push('on:' + e.data + (this === ch.port1)); }; \
         function listener(e) { log.push('listener:' + e.data.n); } \
         ch.port1.addEventListener('message', listener); \
         ch.port2.postMessage('a'); \
         ch.port2.onmessage = function (e) { log.push('back:' + e.data); }; \
         ch.port1.postMessage('b'); \
         log.push('sync');",
    )
    .unwrap();
    let before = ctx.eval_script(&mut doc, "log.join()").unwrap();
    ctx.tick_timers(&mut doc, 0).unwrap();
    let after = ctx
        .eval_script(
            &mut doc,
            "ch.port1.removeEventListener('message', listener); \
             ch.port1.onmessage = null; ch.port1.addEventListener('message', listener); \
             ch.port2.postMessage({ n: 5 }); log.join()",
        )
        .unwrap();
    ctx.tick_timers(&mut doc, 0).unwrap();
    let last = ctx.eval_script(&mut doc, "log.join()").unwrap();
    assert_eq!(before, text("sync"));
    assert_eq!(after, text("sync,on:atrue,listener:undefined,back:b"));
    assert_eq!(
        last,
        text("sync,on:atrue,listener:undefined,back:b,listener:5")
    );
}

#[test]
fn append_prepend_replace_children_and_toggle_attribute() {
    let value = run(
        "var d = document.createElement('div'); var b = document.createElement('b'); \
         d.append('x', b); d.prepend('first'); var before = d.textContent + d.childNodes.length; \
         var on = d.toggleAttribute('hidden'); var off = d.toggleAttribute('hidden'); \
         var forced = d.toggleAttribute('open', true) && d.hasAttribute('open'); \
         d.replaceChildren('only'); \
         [before, on, off, forced, d.textContent, d.childNodes.length, \
          typeof Element.prototype.append].join();",
    );
    assert_eq!(value, text("firstx3,true,false,true,only,1,function"));
}

#[test]
fn intl_formats_in_the_locales_it_says_it_supports() {
    let value = run(
        "[Intl.NumberFormat.supportedLocalesOf(['en-US', 'pt-BR', 'en']).join('|'), \
          Intl.DateTimeFormat.supportedLocalesOf(['fr', 'vo']).join('|'), \
          new Intl.NumberFormat('pt-BR', { style: 'currency', currency: 'BRL' }).format(1234.5), \
          new Intl.DateTimeFormat('en-US', { timeZone: 'UTC' }).format(new Date(0))].join(';');",
    );
    assert_eq!(value, text("en-US|pt-BR|en;fr;R$\u{a0}1.234,50;1/1/1970"));
}

#[test]
fn document_write_inserts_markup_and_runs_written_scripts() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.eval_script(
        &mut doc,
        "window.log = []; var host = document.createElement('div'); document.appendChild(host); \
         var s = document.createElement('script'); \
         s.textContent = 'document.write(\"<b>hi</b><script>log.push(\\\\\"w\\\\\")<\\\\/script>\"); \
                          log.push(\"after\");'; \
         host.appendChild(s);",
    )
    .unwrap();
    let value = ctx
        .eval_script(
            &mut doc,
            "[log.join(), host.getElementsByTagName('b').length, \
              typeof DocumentType, Object.getPrototypeOf(DocumentType.prototype) === Node.prototype].join()",
        )
        .unwrap();
    assert_eq!(value, text("after,w,1,function,true"));
}

#[test]
fn global_listeners_css_supports_and_reflected_lang() {
    let value = run(
        "var hit = 0; addEventListener('load', function () { hit++; }); \
         var d = document.createElement('div'); d.setAttribute('lang', 'pt'); \
         [typeof addEventListener, CSS.supports('display', 'grid'), CSS.supports('(color: red)'), \
          CSS.supports('not-a-prop', '1'), CSS.supports('--x', '1'), d.lang, \
          document.createElement('p').lang === '', typeof Element.prototype.scrollTo].join();",
    );
    assert_eq!(
        value,
        text("function,true,true,false,true,pt,true,function")
    );
}

fn xhr_context() -> (Document, ScriptContext) {
    use std::sync::Arc;
    let limits = ResourceLimits::strict_for_tests();
    let doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.set_location_href("https://app.example/home/page");
    ctx.set_fetch_resolver(Some(Arc::new(|_, req| {
        if req.url.ends_with("/down") {
            return Err(lumen_error::LumenError::new(
                lumen_error::ErrorTier::Medium,
                lumen_error::Subsystem::Script,
                "NET_TEST_DOWN",
                "test server is down",
            ));
        }
        let header = req
            .headers
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&");
        Ok(crate::ScriptFetchResponse {
            status: 200,
            headers: vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("X-Echo".to_string(), header),
            ],
            body: format!(
                "{{\"url\":\"{}\",\"method\":\"{}\",\"body\":\"{}\"}}",
                req.url,
                req.method,
                String::from_utf8(req.body.clone().unwrap_or_default()).unwrap()
            ),
            binary_body: None,
        })
    })));
    (doc, ctx)
}

#[test]
fn xhr_sends_through_the_resolver_and_completes_as_a_task() {
    let (mut doc, mut ctx) = xhr_context();
    ctx.eval_script(
        &mut doc,
        "window.log = []; var x = new XMLHttpRequest(); \
         x.open('post', 'country.json'); x.setRequestHeader('X-A', '1'); x.responseType = 'json'; \
         x.onreadystatechange = function () { log.push('rs' + this.readyState); }; \
         x.addEventListener('load', function (e) { log.push('load:' + e.target.status + ':' + \
           x.response.url + ':' + x.response.method + ':' + x.response.body); }); \
         x.onloadend = function () { log.push('end:' + x.getResponseHeader('x-echo') + ':' + \
           x.getAllResponseHeaders().indexOf('content-type: application/json')); }; \
         x.send('q=1'); log.push('sync:' + x.readyState);",
    )
    .unwrap();
    ctx.tick_timers(&mut doc, 0).unwrap();
    let log = ctx.eval_script(&mut doc, "log.join('|')").unwrap();
    assert_eq!(
        log,
        text("sync:1|rs4|load:200:https://app.example/home/country.json:POST:q=1|end:X-A=1&content-type=text/plain;charset=UTF-8:0")
    );
}

#[test]
fn synchronous_xhr_finishes_inside_send() {
    let (mut doc, mut ctx) = xhr_context();
    let value = ctx
        .eval_script(
            &mut doc,
            "var x = new XMLHttpRequest(); x.open('GET', '/a', false); x.send(); \
             [x.readyState, x.status, x.statusText, JSON.parse(x.responseText).url].join();",
        )
        .unwrap();
    assert_eq!(value, text("4,200,OK,https://app.example/a"));
}

#[test]
fn failed_xhr_fires_error_and_abort_cancels_delivery() {
    let (mut doc, mut ctx) = xhr_context();
    ctx.eval_script(
        &mut doc,
        "window.log = []; var x = new XMLHttpRequest(); x.open('GET', '/down'); \
         x.onerror = function () { log.push('error:' + x.status + ':' + x.readyState); }; \
         x.onload = function () { log.push('load'); }; x.send(); \
         var y = new XMLHttpRequest(); y.open('GET', '/b'); \
         y.onload = function () { log.push('y-load'); }; \
         y.onabort = function () { log.push('y-abort'); }; y.send(); y.abort();",
    )
    .unwrap();
    ctx.tick_timers(&mut doc, 0).unwrap();
    let log = ctx.eval_script(&mut doc, "log.join('|')").unwrap();
    assert_eq!(log, text("y-abort|error:0:4"));
}

#[test]
fn insert_adjacent_places_markup_elements_and_text() {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    let order = ctx
        .eval_script(
            &mut doc,
            "var box = document.createElement('div'); document.appendChild(box); \
             var p = document.createElement('p'); p.textContent = 'p'; box.appendChild(p); \
             p.insertAdjacentHTML('beforebegin', '<i>1</i><i>2</i>'); \
             p.insertAdjacentHTML('afterbegin', '<b>3</b><script>window.ran = 1</script>'); \
             p.insertAdjacentText('beforeend', '4'); \
             var em = document.createElement('em'); em.textContent = '5'; \
             p.insertAdjacentElement('AfterEnd', em); \
             box.textContent + ' ' + typeof window.ran;",
        )
        .unwrap();
    assert_eq!(order, text("123window.ran = 1p45 undefined"));
    assert!(ctx
        .eval_script(&mut doc, "p.insertAdjacentHTML('inside', 'x')")
        .is_err());
}

#[test]
fn collection_methods_read_as_functions() {
    let value = run(
        "var m = new Map(), w = new WeakMap(), s = new Set(), k = {}; \
         var bound = w.set.bind(w, k, 1); m.set.call(m, k, 2); var add = s.add; add.call(s, 3); \
         [typeof m.set, typeof m.add, typeof s.get, m.get(k), s.has(3), bound() === w, \
          w.get(k)].join();",
    );
    assert_eq!(value, text("function,undefined,undefined,2,true,true,1"));
}

#[test]
fn weak_collections_are_their_own_kind() {
    // A private-field helper as bundlers emit it: `WeakSet` brands get `add`, the rest `set`.
    let value = run(
        "var ws = new WeakSet(), wm = new WeakMap(), m = new Map(), k = {}; \
         var add = function (o, t, v) { return t instanceof WeakSet ? t.add(o) : t.set(o, v); }; \
         add(k, ws); add(k, wm, 7); \
         var tag = function (v) { return Object.prototype.toString.call(v); }; \
         var threw = function (f) { try { f(); return 'no'; } catch (e) { return e instanceof TypeError; } }; \
         [ws instanceof WeakSet, ws instanceof Set, wm instanceof WeakMap, wm instanceof Map, \
          m instanceof WeakMap, ws.has(k), wm.get(k), tag(ws), tag(wm), \
          typeof WeakSet.prototype.add, typeof WeakMap.prototype.set, typeof ws.forEach, \
          typeof wm.size, typeof wm.keys, threw(function () { wm.set(1, 2); }), \
          threw(function () { ws.add('x'); }), threw(function () { new WeakSet([1]); }), \
          new WeakMap([[k, 3]]).get(k), wm.set(k, 1) === wm, wm.delete(k), wm.has(k)].join();",
    );
    assert_eq!(
        value,
        text(
            "true,false,true,false,false,true,7,[object WeakSet],[object WeakMap],\
             function,function,undefined,undefined,undefined,true,true,true,3,true,true,false"
        )
    );
}

#[test]
fn intl_locale_parses_language_tags() {
    let value = run(
        "var l = new Intl.Locale('pt-br'); var z = new Intl.Locale('zh_Hant_TW', { region: 'HK' }); \
         [l.language, l.region, l.baseName, l.toString(), z.script, z.region, z.baseName, \
          typeof new Intl.Locale('en').region].join();",
    );
    assert_eq!(
        value,
        text("pt,BR,pt-BR,pt-BR,Hant,HK,zh-Hant-HK,undefined")
    );
}

#[test]
fn rel_list_and_reflected_attributes() {
    let value = run(
        "var l = document.createElement('link'); l.rel = 'preload x'; var r = l.relList; \
         r.add('y'); r.remove('x'); var d = document.createElement('div'); \
         d.title = 't'; d.lang = 'pt'; d.dir = 'rtl'; \
         [r.supports('prefetch'), r.supports('bogus'), r.length, l.rel, r.contains('y'), \
          typeof d.relList, d.getAttribute('title'), d.getAttribute('lang'), d.dir, \
          PerformanceObserver.supportedEntryTypes.length].join();",
    );
    assert_eq!(
        value,
        text("true,false,2,preload y,true,undefined,t,pt,rtl,0")
    );
}

#[test]
fn intl_plural_rules_select_english_categories() {
    let value = run(
        "var p = new Intl.PluralRules('en'), o = new Intl.PluralRules('en', { type: 'ordinal' }); \
         [p.select(1), p.select(2), o.select(1), o.select(22), o.select(13), o.select(103), \
          o.resolvedOptions().pluralCategories.length, 'PluralRules' in Intl].join();",
    );
    assert_eq!(value, text("one,other,one,two,other,few,4,true"));
}

#[test]
fn maps_and_sets_keep_properties_scripts_store_on_them() {
    // An event library keeps its helpers on a `Map` it puts on `window`, and wraps its `set`.
    let value = run("var root = new Map(), calls = 0; window.lib = root; \
         window.lib.triggerFor = function () { return 'hi'; }; \
         if (window.lib._private === undefined) window.lib._private = {}; \
         window.lib._private.store = 5; \
         root.set = function (k, v) { calls++; return Map.prototype.set.apply(this, [k, v]); }; \
         root.set('a', 1); var s = new Set(); s.tag = 'x'; var other = new Map(); \
         [window.lib._private.store, root.triggerFor(), calls, root.get('a'), root.size, s.tag, \
          other._private, typeof other.set].join();");
    assert_eq!(value, text("5,hi,1,1,1,x,,function"));
}

#[test]
fn arrays_call_what_they_inherit_as_methods() {
    // lodash's deep clone makes the copy with `array.constructor(length)`.
    let value = run("var a = [1, 2, 3]; var copy = a.constructor(a.length); \
         [Array.isArray(copy), copy.length, a.hasOwnProperty(0), a.propertyIsEnumerable('length'), \
          a.toString(), [].constructor === Array].join();");
    assert_eq!(value, text("true,3,true,false,1,2,3,true"));
}

#[test]
fn set_and_map_for_each_visit_entries_added_while_iterating() {
    // Apollo Client expands fragment spreads by adding selections to a Set inside its
    // forEach; a snapshot would skip them (Twitch side navigation lost ShelfEdge.node).
    let value = run("var selections = new Set(['spread']); var visited = []; \
         selections.forEach(function (selection) { \
           visited.push(selection); \
           if (selection === 'spread') { selections.add('cursor'); selections.add('node'); } \
         }); \
         var m = new Map([['a', 1]]); var keys = []; \
         m.forEach(function (v, k) { keys.push(k); if (k === 'a') m.set('b', 2); }); \
         var merged = {}; selections.forEach(function (f) { merged[f] = true; }); \
         [visited.join('+'), keys.join('+'), Object.keys(merged).join('+')].join();");
    assert_eq!(value, text("spread+cursor+node,a+b,spread+cursor+node"));
}

#[test]
fn set_and_map_for_each_follow_live_deletions_and_reinsertions() {
    let value = run(
        "var s = new Set(['a', 'b', 'c']); var seen = []; \
         s.forEach(function (v) { seen.push(v); if (v === 'a') { s.delete('b'); s.delete('a'); } }); \
         var r = new Set(['a', 'b']); var reseen = []; \
         r.forEach(function (v) { reseen.push(v); \
           if (v === 'a') { r.delete('b'); r.add('b'); } \
           if (reseen.length > 5) throw new Error('loop'); }); \
         var m = new Map([['a', 1], ['b', 2], ['c', 3]]); var mseen = []; \
         m.forEach(function (v, k) { mseen.push(k); if (k === 'a') { m.delete('a'); m.delete('b'); m.set('d', 4); } }); \
         var c = new Set(['a', 'b']); var cseen = []; \
         c.forEach(function (v) { cseen.push(v); if (v === 'a') { c.clear(); c.add('z'); } }); \
         [seen.join('+'), reseen.join('+'), mseen.join('+'), cseen.join('+')].join();",
    );
    assert_eq!(value, text("a+c,a+b,a+c+d,a+z"));
}

#[test]
fn set_and_map_iterators_visit_entries_added_while_iterating() {
    // for..of, keys(), values(), entries(), [Symbol.iterator]() and manual next() all read
    // the collection live, as the specification requires.
    let value = run("var out = []; \
         var s = new Set(['a']); \
         for (var v of s) { out.push(v); if (v === 'a') { s.add('b'); s.add('c'); } } \
         var s2 = new Set(['a']); var it = s2.values(); var r = it.next(); var seen = [r.value]; \
         s2.add('b'); while (!(r = it.next()).done) seen.push(r.value); \
         var s3 = new Set(['a']); var ks = []; for (var k of s3.keys()) { ks.push(k); if (k === 'a') s3.add('b'); } \
         var s4 = new Set(['a']); var es = []; for (var e of s4.entries()) { es.push(e.join('')); if (e[0] === 'a') s4.add('b'); } \
         var s5 = new Set(['a']); var si = []; for (var v of s5[Symbol.iterator]()) { si.push(v); if (v === 'a') s5.add('b'); } \
         var m = new Map([['a', 1]]); var mk = []; for (var k of m.keys()) { mk.push(k); if (k === 'a') m.set('b', 2); } \
         var m2 = new Map([['a', 1]]); var mv = []; for (var v of m2.values()) { mv.push(v); if (v === 1) m2.set('b', 2); } \
         var m3 = new Map([['a', 1]]); var me = []; var mit = m3.entries(); var mr; \
         while (!(mr = mit.next()).done) { me.push(mr.value.join('')); if (mr.value[0] === 'a') m3.set('b', 2); } \
         var m4 = new Map([['a', 1]]); var mf = []; for (var e of m4) { mf.push(e[0]); if (e[0] === 'a') m4.set('b', 2); } \
         var m5 = new Map([['a', 1]]); var ms = []; for (var e of m5[Symbol.iterator]()) { ms.push(e[0]); if (e[0] === 'a') m5.set('b', 2); } \
         [out.join('+'), seen.join('+'), ks.join('+'), es.join('+'), si.join('+'), \
          mk.join('+'), mv.join('+'), me.join('+'), mf.join('+'), ms.join('+')].join();");
    assert_eq!(value, text("a+b+c,a+b,a+b,aa+bb,a+b,a+b,1+2,a1+b2,a+b,a+b"));
}

#[test]
fn set_and_map_iterators_follow_live_deletions_and_reinsertions() {
    let value = run("var s = new Set(['a', 'b', 'c']); var seen = []; \
         for (var v of s.values()) { seen.push(v); if (v === 'a') { s.delete('b'); s.delete('a'); } } \
         var r = new Set(['a', 'b']); var reseen = []; var rit = r[Symbol.iterator](); var rr; \
         while (!(rr = rit.next()).done) { reseen.push(rr.value); \
           if (rr.value === 'a') { r.delete('b'); r.add('b'); } \
           if (reseen.length > 5) throw new Error('loop'); } \
         var m = new Map([['a', 1], ['b', 2], ['c', 3]]); var mseen = []; \
         for (var e of m.entries()) { mseen.push(e[0]); if (e[0] === 'a') { m.delete('a'); m.delete('b'); m.set('d', 4); } } \
         var c = new Set(['a', 'b']); var cseen = []; \
         for (var v of c) { cseen.push(v); if (v === 'a') { c.clear(); c.add('z'); } } \
         var n = new Map([['a', 1], ['b', 2]]); var nseen = []; \
         for (var k of n.keys()) { nseen.push(k); if (k === 'a') { n.delete('b'); n.set('b', 3); } } \
         [seen.join('+'), reseen.join('+'), mseen.join('+'), cseen.join('+'), nseen.join('+')].join();");
    assert_eq!(value, text("a+c,a+b,a+c+d,a+z,a+b"));
}

#[test]
fn exhausted_set_and_map_iterators_stay_done_after_additions() {
    let value = run("var s = new Set(['a']); var it = s.values(); it.next(); \
         var end = it.next(); s.add('b'); var after = it.next(); \
         var m = new Map([['a', 1]]); var mit = m.entries(); mit.next(); mit.next(); m.set('b', 2); \
         var mafter = mit.next(); \
         var e = new Set(); var eit = e.keys(); var eend = eit.next(); e.add('x'); var eafter = eit.next(); \
         [end.done, after.done, after.value, mafter.done, eend.done, eafter.done].join();");
    assert_eq!(value, text("true,true,,true,true,true"));
}

#[test]
fn spread_and_array_from_read_sets_and_maps() {
    let value = run("var s = new Set(['a', 'b']); var m = new Map([['k', 1]]); \
         var copy = new Set(s); copy.add('c'); var mcopy = new Map(m); \
         [[...s].join('+'), [...m].map(function (e) { return e.join(''); }).join('+'), \
          Array.from(s).join('+'), Array.from(m.keys()).join('+'), Array.from(s.entries(), function (e) { return e.join(''); }).join('+'), \
          [...copy].join('+'), mcopy.get('k'), new Set([...s, 'c']).size, \
          (function () { var [first, ...rest] = s; return first + ':' + rest.join('+'); })(), \
          (function* () { yield* m; })().next().value.join('')].join();");
    assert_eq!(value, text("a+b,k1,a+b,k,aa+bb,a+b+c,1,3,a:b,k1"));
}

#[test]
fn live_iterators_keep_their_set_and_map_alive_across_collections() {
    // Only the iterator refers to the collection; collecting between scripts must not empty it.
    let limits = ResourceLimits::browsing();
    let mut doc = Document::new(limits);
    let mut ctx = ScriptContext::new(limits);
    ctx.eval_script(
        &mut doc,
        "var held; (function () { var s = new Set([{ n: 'first' }, { n: 'second' }]); \
           held = s.values(); })(); \
         var heldMap; (function () { var m = new Map([[{ n: 'key' }, { n: 'value' }]]); \
           heldMap = m.entries(); })(); \
         held.next();",
    )
    .unwrap();
    for _ in 0..3 {
        ctx.eval_script(
            &mut doc,
            "for (var i = 0; i < 5000; i++) { var tmp = { i: i, list: [i, i] }; }",
        )
        .unwrap();
        let stats = ctx
            .collect_garbage(&mut doc)
            .expect("collection between scripts");
        assert!(stats.objects_freed >= 5000, "{stats:?}");
    }
    let value = ctx
        .eval_script(
            &mut doc,
            "var rest = held.next().value; var entry = heldMap.next().value; \
             [rest.n, entry[0].n, entry[1].n, held.next().done].join();",
        )
        .unwrap();
    assert_eq!(value, text("second,key,value,true"));
}

#[test]
fn method_call_on_null_reports_null_not_object() {
    let value = run(
        "var msg = ''; try { null.substring(0); } catch (e) { msg = e.name + ':' + e.message; } \
         typeof null + '|' + msg",
    );
    let ScriptValue::String(text) = value else {
        panic!("expected string, got {value:?}");
    };
    assert!(text.starts_with("object|TypeError:"), "{text}");
    assert!(text.contains("non-object value (null)"), "{text}");
    assert!(!text.contains("non-object value (object)"), "{text}");
}

#[test]
fn date_now_and_new_date_return_integer_milliseconds() {
    let value = run("var a = Date.now(); var b = new Date().getTime(); \
         [Number.isInteger(a), Number.isInteger(b), a > 0, b >= a].join(',')");
    assert_eq!(value, text("true,true,true,true"));
}

#[test]
fn promise_then_honors_symbol_species_and_subclasses() {
    let mut doc = Document::new(ResourceLimits::default());
    let mut ctx = ScriptContext::new(ResourceLimits::default());
    ctx.eval_script(
        &mut doc,
        "var out = []; \
         var p = Promise.resolve(1); \
         var Fake = function(exec) { exec(function() {}, function() {}); }; \
         (p.constructor = {})[Symbol.species] = Fake; \
         out.push(p.then(function() {}) instanceof Fake); \
         class SubP extends Promise {} \
         var sub = SubP.resolve(2).then(function(v) { return v + 3; }); \
         out.push(sub instanceof SubP); \
         sub.then(function(v) { out.push(v); });",
    )
    .unwrap();
    ctx.drain_microtasks(&mut doc).unwrap();
    let value = ctx.eval_script(&mut doc, "out.join(',')").unwrap();
    assert_eq!(value, text("true,true,5"));
}

#[test]
fn destructuring_null_or_undefined_names_property() {
    let value = run("var a = '', b = ''; \
         try { var { userId } = undefined; } catch (e) { a = e.message; } \
         try { var { token } = null; } catch (e) { b = e.message; } \
         a + '|' + b");
    let ScriptValue::String(msg) = value else {
        panic!("expected string, got {value:?}");
    };
    assert!(
        msg.contains("cannot destructure property 'userId' of undefined"),
        "{msg}"
    );
    assert!(
        msg.contains("cannot destructure property 'token' of null"),
        "{msg}"
    );
}

#[test]
fn slot_assigned_methods_live_on_html_slot_element_prototype_only() {
    let value = run(
        "var host = document.createElement('div');          var light = document.createElement('span');          host.appendChild(light);          var shadow = host.attachShadow({ mode: 'open' });          var slot = document.createElement('slot');          shadow.appendChild(slot);          var err = '';          try { HTMLSlotElement.prototype.assignedElements.call(light); } catch (e) { err = e.message; }          [typeof light.assignedElements, typeof light.assignedNodes,           light.assignedElements?.(), typeof slot.assignedElements,           slot.assignedElements().length,           typeof Element.prototype.assignedElements,           typeof HTMLSlotElement.prototype.assignedElements,           err.indexOf('non-<slot>') >= 0].join(',')",
    );
    assert_eq!(
        value,
        text("undefined,undefined,,function,1,undefined,function,true")
    );
}

#[test]
fn history_prototype_state_accessor_allows_safe_patching() {
    let value = run(
        "history.replaceState({ k: 42 }, '', '/start');          var desc = Object.getOwnPropertyDescriptor(History.prototype, 'state');          var hasGetter = !!(desc && typeof desc.get === 'function');          Object.defineProperty(history, 'originalState', { ...desc });          Object.defineProperty(history, 'state', {            ...desc,            get: function () {              var orig = this.originalState;              return orig ? { wrapped: orig.k } : null;            }          });          [hasGetter, history.originalState.k, history.state.wrapped,           typeof Object.getOwnPropertyDescriptor(History.prototype, 'pushState').value].join(',')",
    );
    assert_eq!(value, text("true,42,42,function"));
}

#[test]
fn optional_super_method_call_preserves_this() {
    let value = run(
        "var log = [];          class A {            connectedCallback() { log.push('A:' + this.tag); }          }          class B extends A {            connectedCallback() { super.connectedCallback(); log.push('B:' + this.tag); }          }          class C extends B {            connectedCallback() {              super.connectedCallback?.();              var missing = super.noSuchMethod?.();              log.push('C:' + this.tag + ':' + missing);            }          }          var c = new C(); c.tag = 'ok'; c.connectedCallback();          log.join('|')",
    );
    assert_eq!(value, text("A:ok|B:ok|C:ok:undefined"));
}

#[test]
fn boolean_prototype_value_of_and_reflect_construct_subclass_custom_element() {
    let value = run(
        "var babelCheck = false;          try {            babelCheck = !Boolean.prototype.valueOf.call(Reflect.construct(Boolean, [], function () {}));          } catch (e) {}          var badErr = '';          try { Boolean.prototype.valueOf.call({}); } catch (e) { badErr = e.message; }          class BaseEl extends HTMLElement {            constructor() { super(); this.fromBase = 1; }          }          function ModalEl() {            var self = Reflect.construct(BaseEl, [], ModalEl);            self.fromModal = 2;            return self;          }          Object.setPrototypeOf(ModalEl.prototype, BaseEl.prototype);          Object.setPrototypeOf(ModalEl, BaseEl);          customElements.define('x-andes-modal', ModalEl);          var body = document.createElement('body'); document.appendChild(body);          var el = document.createElement('x-andes-modal'); body.appendChild(el);          [babelCheck, Boolean.prototype.toString.call(new Boolean(true)),           badErr.indexOf('Boolean') >= 0, el.fromBase, el.fromModal, el.tagName].join(',')",
    );
    assert_eq!(value, text("true,true,true,1,2,X-ANDES-MODAL"));
}

#[test]
fn in_operator_and_reflect_has_check_array_nodelist_and_typed_array_prototypes() {
    let value = run(
        "var div = document.createElement('div');          var span = document.createElement('span');          div.appendChild(span);          var nl = div.querySelectorAll('span');          var hc = div.children;          var ta = new Uint8Array(2);          [Symbol.iterator in Object(nl),           Symbol.iterator in Object(hc),           Symbol.iterator in [],           Symbol.iterator in ta,           'item' in nl,           Reflect.has(nl, Symbol.iterator),           Reflect.has(ta, 'subarray')].join(',')",
    );
    assert_eq!(value, text("true,true,true,true,true,true,true"));
}

#[test]
fn loose_equality_null_and_undefined_never_equal_booleans_or_numbers() {
    let value = run(
        "var toType = function (e) {            return e == null ? String(e) : Object.prototype.toString.call(e).match(/\\s([a-z]+)/i)[1].toLowerCase();          };          [false == null, null == false, false == undefined, undefined == false,           true == null, 0 == null, '' == null, [] == null,           null == undefined, undefined == null, null == null, undefined == undefined,           false == 0, true == 1, false == '',           toType(false), toType(true), toType(null), toType(undefined)].join(',')",
    );
    assert_eq!(
        value,
        text("false,false,false,false,false,false,false,false,true,true,true,true,true,true,true,boolean,boolean,null,undefined")
    );
}

#[test]
fn get_prototype_of_returns_builtin_prototypes_for_host_objects_and_primitives() {
    let value = run(
        "var m = new Map([['k', 1]]);          var mp = Object.getPrototypeOf(m);          var m2 = new mp.constructor(); m2.set('a', 7);          var s = new Set([1]);          var sp = Object.getPrototypeOf(s);          var s2 = new sp.constructor(); s2.add(9);          var o = {}; Object.setPrototypeOf(o, Object.prototype);          var err = '';          try { o.missingMethod(); } catch (e) { err = e.message; }          [mp === Map.prototype, mp.constructor === Map, m2.get('a'),           sp === Set.prototype, s2.has(9),           Object.getPrototypeOf(new Date()) === Date.prototype,           Object.getPrototypeOf(/a/) === RegExp.prototype,           Object.getPrototypeOf(new URL('https://example.com/')) === URL.prototype,           Object.getPrototypeOf(Math) === Object.prototype,           Object.getPrototypeOf(JSON) === Object.prototype,           Object.getPrototypeOf(false) === Boolean.prototype,           Object.getPrototypeOf(Symbol('x')) === Symbol.prototype,           err.indexOf('__lumen_') === -1].join(',')",
    );
    assert_eq!(
        value,
        text("true,true,7,true,true,true,true,true,true,true,true,true,true")
    );
}
#[test]
fn delete_own_property_on_document_and_host_singletons_restores_prototype_methods() {
    let value = run(
        "document.createElement = function () { return { tagName: 'FAKE' }; };          var patched = document.createElement('a').tagName;          var deleted = delete document.createElement;          var restored = document.createElement('a');          restored.href = 'https://example.test/shop';          history.customTemp = 7;          var beforeDel = history.customTemp;          delete history.customTemp;          [patched, deleted, restored.tagName, restored.pathname, beforeDel, typeof history.customTemp].join(',')",
    );
    assert_eq!(value, text("FAKE,true,A,/shop,7,undefined"));
}

#[test]
fn atob_decodes_unpadded_forgiving_base64_and_rejects_invalid_length() {
    let value = run(
        "[atob('Y2VpbA'), atob('YnRvYQ'), atob('Y2VpbA=='), atob(' Y2Vp bA '), atob('YQ'), atob('a')].join('|')",
    );
    assert_eq!(value, text("ceil|btoa|ceil|ceil|a|"));
}

#[test]
fn empty_method_name_diagnostic_uses_bracket_notation() {
    let value = run("var msg = ''; try { Math[''](); } catch (e) { msg = e.message; } msg");
    let ScriptValue::String(msg) = value else {
        panic!("expected string, got {value:?}");
    };
    assert!(
        msg.contains(r#"(calling Math[""])"#),
        "expected bracket notation for empty method name, got: {msg}"
    );
}

#[test]
fn typed_array_proto_assignment_enables_prototype_inheritance_and_methods() {
    let value = run(
        "var t = new Uint8Array(1);          t.__proto__ = { __proto__: Uint8Array.prototype, foo: function () { return 42; } };          [t.foo(), typeof t.subarray, t.subarray(1, 1).byteLength].join(',')",
    );
    assert_eq!(value, text("42,function,0"));
}
#[test]
fn element_to_string_and_value_of_follow_dom_class_names() {
    let value = run(
        "var d = document.createElement('div'); [d.toString(), d.toLocaleString(), d.valueOf() === d].join(',')",
    );
    assert_eq!(
        value,
        text("[object HTMLDivElement],[object HTMLDivElement],true")
    );
}

#[test]
fn legacy_ui_mouse_and_keyboard_event_initializers_work() {
    let value = run(
        "var u = document.createEvent('UIEvent'); u.initUIEvent('resize', true, false, window, 3); var m = document.createEvent('MouseEvent'); m.initMouseEvent('click', true, true, window, 2); var k = document.createEvent('Event'); k.initKeyboardEvent('keydown', false, true); [u.type, u.bubbles, u.cancelable, u.detail, m.type, m.bubbles, m.cancelable, k.type, k.cancelable].join(',')",
    );
    assert_eq!(
        value,
        text("resize,true,false,3,click,true,true,keydown,true")
    );
}

#[test]
fn audio_context_and_offline_audio_context_are_constructible() {
    let value = run(
        "var ctx = new AudioContext({ latencyHint: 'interactive' }); var g = ctx.createGain(); g.connect(ctx.destination); var w = new webkitAudioContext(); var off = new OfflineAudioContext(2, 128, 48000); [ctx.state, ctx.sampleRate, g.gain.value, typeof w.createOscillator, off.length, off.sampleRate].join(',')",
    );
    assert_eq!(value, text("suspended,44100,1,function,128,48000"));
}

#[test]
fn window_constructor_exposes_window_class_and_prototype_members() {
    let value = run(
        "Window.prototype.customFlag = 'ok'; [window.constructor === Window, window.constructor.name, window.customFlag].join(',')",
    );
    assert_eq!(value, text("true,Window,ok"));
}

#[test]
fn for_in_and_for_of_accept_member_and_index_assignment_targets() {
    let value = run(
        "var box = {}; var keys = []; for (box.k in { a: 1, b: 2 }) { keys.push(box.k); } var arr = [0]; var vals = []; for (arr[0] of [10, 20, 30]) { vals.push(arr[0]); } [keys.join(''), box.k, vals.join('-'), arr[0]].join('|')",
    );
    assert_eq!(value, text("ab|b|10-20-30|30"));
}

#[test]
fn regexp_legacy_static_capture_and_context_properties_update_on_match() {
    let value = run(
        r"var before = [RegExp.$1, RegExp.lastMatch].join(':'); /(foo)-(\d+)/.exec('pre foo-42 post'); [before, RegExp.$1, RegExp.$2, RegExp.$3, RegExp.lastMatch, RegExp.lastParen, RegExp.leftContext, RegExp.rightContext, RegExp.input].join('|')",
    );
    assert_eq!(
        value,
        text(":|foo|42||foo-42|42|pre | post|pre foo-42 post")
    );
}

#[test]
fn global_window_event_handler_identifiers_default_to_null() {
    let value =
        run("[onload === null, onerror === null, onresize === null, typeof onload].join(',')");
    assert_eq!(value, text("true,true,true,object"));
}

#[test]
fn array_prototype_aliased_native_methods_and_property_lookup_work() {
    let value = run("Array.prototype._each = Array.prototype.forEach; \
         Array.prototype._reverse = Array.prototype.reverse; \
         var seen = []; \
         [10, 20, 30]._each(function (v) { seen.push(v); }); \
         var rev = [1, 2, 3]._reverse().join(''); \
         [seen.join('-'), rev, []._each === Array.prototype.forEach].join('|')");
    assert_eq!(value, text("10-20-30|321|true"));
}

#[test]
fn script_event_expando_detail_is_readable_on_plain_event() {
    let value = run("var e = document.createEvent('Event'); \
         e.initEvent('lazyunveilread', true, true); \
         e.detail = { firesLoad: true, tag: 'ok' }; \
         [e.type, e.detail.firesLoad, e.detail.tag].join(',')");
    assert_eq!(value, text("lazyunveilread,true,ok"));
}

#[test]
fn esm_transitive_reexports_resolve_through_multiple_live_links() {
    let mut doc = lumen_html::parse_html(
        "<!doctype html><html><body></body></html>",
        &ResourceLimits::default(),
    )
    .expect("parse html")
    .document;
    let mut ctx = ScriptContext::new(ResourceLimits::default());
    ctx.set_location_href("https://app.example/");
    ctx.set_fetch_resolver(Some(std::sync::Arc::new(|_origin, request| {
        let body = match request.url.as_str() {
            "https://app.example/a.js" => {
                "export let count = 1; export function bump() { count += 1; } export function tag(x) { return 'ok:' + x; }"
            }
            "https://app.example/b.js" => {
                "import { count as c, bump as b, tag as t } from './a.js'; export { c as midCount, b as midBump, t as midTag };"
            }
            other => panic!("unexpected module fetch: {other}"),
        };
        Ok(crate::ScriptFetchResponse {
            status: 200,
            headers: Vec::new(),
            body: body.to_owned(),
            binary_body: None,
        })
    })));
    ctx.eval_module(
        &mut doc,
        "import { midCount as n, midBump as inc, midTag as wrap } from './b.js'; \
         var first = n; inc(); \
         window.__esmOut = [first, n, wrap('v')].join('|');",
        Some("https://app.example/entry.js"),
    )
    .expect("eval transitive ESM re-export module");
    let out = ctx
        .eval_script(&mut doc, "window.__esmOut")
        .expect("read __esmOut");
    assert_eq!(out, text("1|2|ok:v"));
}

#[test]
fn shared_large_strings_are_charged_once_and_released_on_replacement() {
    let limits = ResourceLimits {
        max_script_heap_bytes: 256 * 1024,
        ..ResourceLimits::default()
    };
    let mut doc = lumen_html::parse_html("<!doctype html><html><body></body></html>", &limits)
        .expect("parse html")
        .document;
    let mut ctx = ScriptContext::new(limits);

    let shared_ok = ctx
        .eval_script(
            &mut doc,
            "class Cursor { constructor(s) { this.input = s; } } \
             var big = 'a'.repeat(4096); \
             var list = []; \
             for (var i = 0; i < 200; i++) { list.push(new Cursor(big)); } \
             list.length + ':' + list[199].input.length",
        )
        .expect("shared large string copies should fit easily in 256 KB heap");
    assert_eq!(shared_ok, text("200:4096"));

    let loop_ok = ctx
        .eval_script(
            &mut doc,
            "var acc = 'x'.repeat(4096); \
             for (var j = 0; j < 200; j++) { acc = acc.slice(0, 4096) + String(j); } \
             acc.length > 4096",
        )
        .expect("replaced large strings should release promptly");
    assert_eq!(loop_ok, ScriptValue::Bool(true));

    let distinct_err = ctx
        .eval_script(
            &mut doc,
            "var hold = []; \
             for (var k = 0; k < 200; k++) { hold.push(String(k) + 'z'.repeat(4096)); } \
             hold.length",
        )
        .expect_err("retaining 200 distinct 4 KB strings must exceed 256 KB heap limit");
    assert_eq!(distinct_err.code, "SCRIPT_HEAP_BYTES");
}

#[test]
fn function_to_string_preserves_original_source_text() {
    let out = run("function greet(a) { return a + '!'; } \
         var expr = function() { return 'c3Vic3Ry'; }; \
         var arrow = (x) => x * 2; \
         var decoded = atob(String(expr).match(/c3Vic3Ry/)[0]); \
         [ \
           greet.toString().includes('return a +'), \
           String(expr).includes('c3Vic3Ry'), \
           arrow.toString(), \
           decoded, \
           'abcdef'[decoded](1, 3) \
         ].join('|')");
    assert_eq!(out, text("true|true|(x) => x * 2|substr|bcd"));
}

#[test]
fn get_computed_style_exposes_indexed_names_length_and_webkit_aliases() {
    let limits = ResourceLimits::default();
    let mut doc = lumen_html::parse_html("<!doctype html><html><body></body></html>", &limits)
        .expect("parse html")
        .document;
    let mut ctx = ScriptContext::new(limits);
    let out = ctx
        .eval_script(
            &mut doc,
            "var s = window.getComputedStyle(document.documentElement, ''); \
             var names = Array.prototype.slice.call(s); \
             var m = names.join('').match(/-(moz|webkit|ms)-/); \
             [ \
               s.length > 10, \
               names.length === s.length, \
               typeof s[0] === 'string' && s[0] === s.item(0), \
               m ? m[1] : 'none' \
             ].join('|')",
        )
        .expect("eval getComputedStyle test");
    assert_eq!(out, text("true|true|true|webkit"));
}

#[test]
fn get_computed_style_reads_live_dom_inline_styles_and_stylesheets() {
    let limits = ResourceLimits::default();
    let mut doc = lumen_html::parse_html(
        "<!doctype html><html><head><style id=\"s\">#x { color: red; --v: one; } .b { display: none; }</style></head><body><div id=\"x\"></div></body></html>",
        &limits,
    )
    .expect("parse html")
    .document;
    let mut ctx = ScriptContext::new(limits);
    let out = ctx
        .eval_script(
            &mut doc,
            r#"
            var x = document.getElementById('x');
            var out = [];
            var first = getComputedStyle(x);
            var second = getComputedStyle(x);
            out.push(first.color, second.color, first === second, first === first);
            x.style.color = 'blue';
            out.push(getComputedStyle(x).color, first.color);
            x.setAttribute('class', 'b');
            out.push(getComputedStyle(x).display);
            x.removeAttribute('class');
            out.push(getComputedStyle(x).display);
            document.getElementById('s').textContent = '#x { --v: two; }';
            x.style.color = '';
            out.push(getComputedStyle(x).getPropertyValue('--v'));
            var extra = document.createElement('style');
            extra.textContent = '#x { --v: three; }';
            document.head.appendChild(extra);
            out.push(getComputedStyle(x).getPropertyValue('--v'), getComputedStyle(x).getPropertyValue('--v'));
            document.head.removeChild(extra);
            out.push(getComputedStyle(x).getPropertyValue('--v'));
            out.join('|');
            "#,
        )
        .expect("eval getComputedStyle test");
    assert_eq!(
        out.to_js_string(),
        "rgb(255, 0, 0)|rgb(255, 0, 0)|false|true|rgb(0, 0, 255)|rgb(255, 0, 0)|none|block|two|three|three|two"
    );
}

#[test]
fn class_prototype_getters_setters_and_computed_methods_are_non_enumerable() {
    let out = run("var k = 'comp'; \
         var getterRanInSuper = false; \
         class Base { \
           constructor() { \
             for (var p in this) { \
               if (p === 'Module' || p === 'comp' || p === 'helper') { \
                 getterRanInSuper = true; \
               } \
             } \
           } \
         } \
         class Child extends Base { \
           constructor() { \
             super(); \
             this.config = { ok: true }; \
           } \
           get Module() { return this.config.ok; } \
           set Module(v) { this.config.ok = v; } \
           [k]() { return 42; } \
           helper() { return 1; } \
         } \
         var c = new Child(); \
         var keys = []; \
         for (var name in c) keys.push(name); \
         [ \
           getterRanInSuper, \
           keys.join(','), \
           Object.keys(Child.prototype).length, \
           c.Module, \
           c.comp() \
         ].join('|')");
    assert_eq!(out, text("false|config|0|true|42"));
}

#[test]
fn mutation_observer_respects_attribute_filter_and_attribute_old_value() {
    let limits = ResourceLimits::default();
    let mut doc = lumen_html::parse_html(
        "<!doctype html><html><body><div id='t'></div></body></html>",
        &limits,
    )
    .expect("parse html")
    .document;
    let mut ctx = ScriptContext::new(limits);
    ctx.eval_script(
        &mut doc,
        "var filtered = []; \
         var withOld = []; \
         var el = document.getElementById('t'); \
         var o1 = new MutationObserver(function(recs) { \
           recs.forEach(function(r) { \
             filtered.push(r.attributeName + ':' + String(r.oldValue)); \
             el.setAttribute('data-style', 'updated'); \
           }); \
         }); \
         o1.observe(el, { attributes: true, attributeFilter: ['class'] }); \
         var o2 = new MutationObserver(function(recs) { \
           recs.forEach(function(r) { \
             withOld.push(r.attributeName + ':' + (r.oldValue === null ? 'null' : r.oldValue)); \
           }); \
         }); \
         o2.observe(el, { attributes: true, attributeOldValue: true }); \
         el.setAttribute('data-ignored', '1'); \
         el.setAttribute('class', 'a'); \
         el.setAttribute('class', 'b'); \
         el.removeAttribute('class');",
    )
    .expect("eval observer setup");
    let out = ctx
        .eval_script(&mut doc, "filtered.join(',') + '|' + withOld.join(',')")
        .expect("read observer results");
    assert_eq!(
        out,
        text("class:null,class:null,class:null|data-ignored:null,class:null,class:a,class:b,data-style:null,data-style:updated,data-style:updated")
    );
}

fn html_doc(html: &str) -> lumen_dom::Document {
    lumen_html::parse_html(html, &ResourceLimits::default())
        .expect("parse html")
        .document
}

#[test]
fn keyframe_effect_and_animation_constructor_work_with_document_timeline() {
    let mut doc = html_doc("<!doctype html><div id='box'></div>");
    let mut ctx = ScriptContext::new(ResourceLimits::strict_for_tests());
    let out = ctx
        .eval_script(
            &mut doc,
            "var el = document.getElementById('box'); \
             var eff = new KeyframeEffect(el, [{ opacity: '0' }, { opacity: '1' }], { duration: 100, fill: 'forwards' }); \
             var copy = new KeyframeEffect(eff); \
             var anim = new Animation(eff, document.timeline); \
             anim.play(); \
             anim.finish(); \
             [eff instanceof AnimationEffect, eff instanceof KeyframeEffect, copy.target === el, \
              anim instanceof Animation, document.timeline instanceof DocumentTimeline, \
              el.style.opacity, eff.getKeyframes().length].join(',');",
        )
        .expect("KeyframeEffect and Animation construct cleanly");
    assert_eq!(out, text("true,true,true,true,true,1,2"));
}

#[test]
fn response_body_getter_does_not_mark_body_used_until_disturbed() {
    let mut doc = html_doc("<!doctype html><p>hi</p>");
    let mut ctx = ScriptContext::new(ResourceLimits::strict_for_tests());
    ctx.eval_script(
        &mut doc,
        "var res1 = new Response('{\"ok\":true}'); \
         var hasBody = Boolean(res1.body); \
         var usedAfterInspect = res1.bodyUsed; \
         var cloned = res1.clone(); \
         var out = ''; \
         res1.json().then(function(j) { return cloned.text().then(function(t) { out = hasBody + ',' + usedAfterInspect + ',' + j.ok + ',' + t.length; }); }); \
         var res2 = new Response('abc'); \
         res2.body.getReader(); \
         var usedAfterReader = res2.bodyUsed;",
    )
    .expect("eval Response body test");
    let out = ctx
        .eval_script(&mut doc, "out + ',' + usedAfterReader")
        .expect("read Response body result");
    assert_eq!(out, text("true,false,true,11,true"));
}

#[test]
fn mutation_observer_observe_accepts_document_and_script_backed_documents() {
    let mut doc = html_doc("<!doctype html><div id='host'></div>");
    let mut ctx = ScriptContext::new(ResourceLimits::strict_for_tests());
    let out = ctx
        .eval_script(
            &mut doc,
            "var count = 0; \
             var obs = new MutationObserver(function(recs) { count += recs.length; }); \
             obs.observe(document, { childList: true, subtree: true }); \
             var parsed = new DOMParser().parseFromString('<p>a</p>', 'text/html'); \
             obs.observe(parsed, { childList: true, subtree: true }); \
             var frag = document.createDocumentFragment(); \
             obs.observe(frag, { childList: true }); \
             var shadow = document.getElementById('host').attachShadow({ mode: 'open' }); \
             obs.observe(shadow, { childList: true }); \
             parsed.body.appendChild(parsed.createElement('span')); \
             'ok';",
        )
        .expect("MutationObserver.observe accepts all DOM node targets");
    assert_eq!(out, text("ok"));
}

#[test]
fn window_speech_synthesis_exposes_get_voices_and_controls() {
    let mut doc = html_doc("<!doctype html><p>hi</p>");
    let mut ctx = ScriptContext::new(ResourceLimits::strict_for_tests());
    let out = ctx
        .eval_script(
            &mut doc,
            "var u = new SpeechSynthesisUtterance('hello'); \
             window.speechSynthesis.speak(u); \
             window.speechSynthesis.cancel(); \
             [window.speechSynthesis instanceof SpeechSynthesis, \
              Array.isArray(window.speechSynthesis.getVoices()), \
              window.speechSynthesis.getVoices().length, \
              u.text].join(',');",
        )
        .expect("speechSynthesis works");
    assert_eq!(out, text("true,true,0,hello"));
}

#[test]
fn direct_eval_sees_enclosing_lexical_scope_while_indirect_eval_uses_global() {
    let mut doc = html_doc("<!doctype html><p>hi</p>");
    let mut ctx = ScriptContext::new(ResourceLimits::strict_for_tests());
    let out = ctx
        .eval_script(
            &mut doc,
            "function run(__webpack_require__) { \
               var a = eval('__webpack_require__(20) + 2'); \
               var b = (0, eval)('typeof __webpack_require__'); \
               return a + ',' + b; \
             } \
             run(function(n) { return n * 2; });",
        )
        .expect("direct and indirect eval scopes");
    assert_eq!(out, text("42,undefined"));
}

#[test]
fn non_strict_arguments_callee_returns_current_function_and_is_non_enumerable() {
    let mut doc = html_doc("<!doctype html><p>hi</p>");
    let mut ctx = ScriptContext::new(ResourceLimits::strict_for_tests());
    let out = ctx
        .eval_script(
            &mut doc,
            "function fact(n) { \
               if (n <= 1) return 1; \
               return n * arguments.callee(n - 1); \
             } \
             function checkEnum(a) { return Object.keys(arguments).join(','); } \
             function strictCheck() { 'use strict'; return typeof arguments.callee; } \
             [fact(5), checkEnum('x'), strictCheck()].join('|');",
        )
        .expect("arguments.callee works in non-strict functions");
    assert_eq!(out, text("120|0|undefined"));
}

#[test]
fn super_property_assignment_invokes_superclass_setter_without_recursing() {
    let mut doc = html_doc("<!doctype html><p>hi</p>");
    let mut ctx = ScriptContext::new(ResourceLimits::strict_for_tests());
    let out = ctx
        .eval_script(
            &mut doc,
            "class Base { \
               constructor() { this._speed = 1; } \
               get speed() { return this._speed; } \
               set speed(v) { this._speed = v * 2; } \
             } \
             class Sub extends Base { \
               get speed() { return super.speed; } \
               set speed(v) { super.speed = v; this.resetCalled = true; } \
             } \
             var s = new Sub(); \
             s.speed = 5; \
             [s.speed, s.resetCalled].join(',');",
        )
        .expect("super.speed = v invokes Base setter");
    assert_eq!(out, text("10,true"));
}

#[test]
fn element_attribute_node_ns_methods_and_descriptors_exist() {
    let mut doc = html_doc("<!doctype html><div id='a'></div>");
    let mut ctx = ScriptContext::new(ResourceLimits::strict_for_tests());
    let out = ctx
        .eval_script(
            &mut doc,
            "var d1 = Object.getOwnPropertyDescriptor(Element.prototype, 'setAttributeNode'); \
             var d2 = Object.getOwnPropertyDescriptor(Element.prototype, 'setAttributeNodeNS'); \
             var d3 = Object.getOwnPropertyDescriptor(Element.prototype, 'getAttributeNodeNS'); \
             var el = document.getElementById('a'); \
             el.setAttribute('data-k', 'v1'); \
             var attr = el.getAttributeNodeNS(null, 'data-k'); \
             [d1.configurable, d2.configurable, d3.configurable, attr.value].join(',');",
        )
        .expect("Element attribute node NS descriptors");
    assert_eq!(out, text("true,true,true,v1"));
}

#[test]
fn observers_expose_bindable_prototype_methods() {
    let mut doc = html_doc("<!doctype html><div id='a'></div>");
    let mut ctx = ScriptContext::new(ResourceLimits::strict_for_tests());
    let out = ctx
        .eval_script(
            &mut doc,
            "var io = new IntersectionObserver(function() {}); \
             var ro = new ResizeObserver(function() {}); \
             var po = new PerformanceObserver(function() {}); \
             var obsFn = io.observe.bind(io); \
             obsFn(document.getElementById('a')); \
             [io instanceof IntersectionObserver, typeof io.observe, typeof ro.observe, \
              typeof po.disconnect, Array.isArray(io.takeRecords()), \
              Array.isArray(PerformanceObserver.supportedEntryTypes)].join(',');",
        )
        .expect("observer methods are bindable");
    assert_eq!(out, text("true,function,function,function,true,true"));
}

#[test]
fn window_to_string_lookup_accessors_iterator_from_and_string_to_locale_string() {
    let mut doc = html_doc("<!doctype html><p>hi</p>");
    let mut ctx = ScriptContext::new(ResourceLimits::strict_for_tests());
    let out = ctx
        .eval_script(
            &mut doc,
            "var o = {}; \
             o.__defineGetter__('x', function() { return 7; }); \
             o.__defineSetter__('x', function(v) { this._v = v; }); \
             var hasXhrLookup = typeof XMLHttpRequest.prototype.__lookupSetter__ === 'function'; \
             var xhrRes = XMLHttpRequest.prototype.__lookupSetter__('nonexistent'); \
             var itVals = Iterator.from([1, 2, 3]).map(function(n) { return n * 10; }).toArray(); \
             [window.toString(), o.x, typeof o.__lookupGetter__('x'), typeof o.__lookupSetter__('x'), \
              hasXhrLookup, xhrRes === undefined, itVals.join('-'), 'abc'.toLocaleString()].join('|');",
        )
        .expect("standard APIs work");
    assert_eq!(
        out,
        text("[object Window]|7|function|function|true|true|10-20-30|abc")
    );
}

#[test]
fn nested_dispatch_event_does_not_run_inserted_scripts_synchronously() {
    let mut doc = html_doc("<!doctype html><body></body>");
    let mut ctx = ScriptContext::new(ResourceLimits::strict_for_tests());
    let out = ctx
        .eval_script(
            &mut doc,
            "var log = [];              function inject() {                var s = document.createElement('script');                s.textContent = 'log.push(1);';                s.onload = function() { log.push('onload:' + typeof done); };                var done;                document.body.appendChild(s);                window.dispatchEvent(new CustomEvent('script-loadstart'));                done = function() { return 'ok'; };                log.push('after-inject');              }              inject();              log.join(',');",
        )
        .expect("inject runs without running inserted script inside dispatchEvent");
    assert_eq!(out, text("after-inject"));
    let final_log = ctx
        .eval_script(&mut doc, "log.join(',');")
        .expect("inserted script ran after top-level script returned");
    assert_eq!(final_log, text("after-inject,1"));
}

#[test]
fn new_date_clones_date_and_primitive_unknown_methods_throw_type_error() {
    let mut doc = html_doc("<!doctype html><p>hi</p>");
    let mut ctx = ScriptContext::new(ResourceLimits::strict_for_tests());
    let out = ctx
        .eval_script(
            &mut doc,
            "var orig = new Date(1700000000000);              var copy = new Date(orig);              var numErr = false;              try { (123).getTime(); } catch (e) { numErr = e instanceof TypeError; }              var boolErr = false;              try { true.nope(); } catch (e) { boolErr = e instanceof TypeError; }              [copy.getTime() === orig.getTime(), numErr, boolErr].join(',');",
        )
        .expect("Date clone and primitive method TypeErrors");
    assert_eq!(out, text("true,true,true"));
}

#[test]
fn error_stack_exposes_sanitized_script_url_without_credentials_or_query() {
    let mut doc = html_doc("<!doctype html><p>hi</p>");
    let mut ctx = ScriptContext::new(ResourceLimits::strict_for_tests());
    ctx.set_location_href("https://example.com/");
    ctx.set_next_script_name("external script #73 (source deadbeef)".to_string());
    ctx.set_next_script_source(
        "https://user:secret@cdn.example.net/web/latest/app.js?token=abc#frag",
    );
    let out = ctx
        .eval_script(
            &mut doc,
            "function f() { return new Error('boom').stack; } f();",
        )
        .expect("error.stack exposes sanitized URL");
    let ScriptValue::String(stack) = out else {
        panic!("expected string stack, got {out:?}");
    };
    assert!(stack.contains("https://cdn.example.net/web/latest/app.js"));
    assert!(!stack.contains("secret"));
    assert!(!stack.contains("token=abc"));
    assert!(!stack.contains("#frag"));
}

#[test]
fn array_and_string_slice_treat_undefined_end_as_length() {
    let mut doc = html_doc("<!doctype html><p>hi</p>");
    let mut ctx = ScriptContext::new(ResourceLimits::strict_for_tests());
    let out = ctx
        .eval_script(
            &mut doc,
            "function helper(a, b, c) { return Array.prototype.slice.call(a, b, c); }              function bindRest(fn) { return fn.bind.apply(fn, [null].concat(helper(arguments, 1))); }              function isType(t, v) { return typeof v === t; }              var isStr = bindRest(isType, 'string');              [                [10, 20, 30].slice(1, undefined).join('-'),                [10, 20, 30].slice(undefined, 2).join('-'),                'abcdef'.slice(2, undefined),                'abcdef'.slice(undefined, 3),                isStr('.splide')              ].join('|');",
        )
        .expect("slice handles undefined bounds");
    assert_eq!(out, text("20-30|10-20|cdef|abc|true"));
}

#[test]
fn media_query_list_methods_are_readable_and_bindable() {
    let mut doc = html_doc("<!doctype html><p>hi</p>");
    let mut ctx = ScriptContext::new(ResourceLimits::strict_for_tests());
    let out = ctx
        .eval_script(
            &mut doc,
            "var mql = window.matchMedia('(min-width: 100px)');              var add = mql.addListener.bind(mql);              var rem = mql.removeListener.bind(mql);              var addEv = mql.addEventListener.bind(mql);              var remEv = mql.removeEventListener.bind(mql);              add(function() {});              rem(function() {});              addEv('change', function() {});              remEv('change', function() {});              [typeof mql.addListener, typeof mql.removeListener, typeof mql.addEventListener, typeof mql.removeEventListener, mql.dispatchEvent(new Event('change'))].join(',');",
        )
        .expect("MediaQueryList methods are readable and bindable");
    assert_eq!(out, text("function,function,function,function,true"));
}

#[test]
fn array_push_generic_to_length_and_readonly_length() {
    let mut doc = Document::new(ResourceLimits::default());
    let mut ctx = ScriptContext::new(ResourceLimits::default());
    let value = ctx.eval_script(
        &mut doc,
        r#"
        var obj = { length: 0x100000000 };
        var r1 = [].push.call(obj, "x");
        var r2 = obj[4294967296] + ":" + obj.length;
        var a = Object.defineProperty([], "length", { writable: false });
        var threw = false;
        try { a.push(); } catch (e) { threw = e instanceof TypeError; }
        var desc = Object.getOwnPropertyDescriptor(a, "length");
        var overflow = false;
        try { [].push.call({ length: 9007199254740991 }, 1); } catch (e) { overflow = e instanceof TypeError; }
        r1 + "|" + r2 + "|" + threw + "|" + desc.writable + "|" + overflow;
        "#,
    )
    .expect("eval");
    assert_eq!(
        value,
        ScriptValue::String("4294967297|x:4294967297|true|false|true".into())
    );
}

#[test]
fn array_includes_and_last_index_of_respect_from_index() {
    let mut doc = Document::new(ResourceLimits::default());
    let mut ctx = ScriptContext::new(ResourceLimits::default());
    let value = ctx
        .eval_script(
            &mut doc,
            r#"
        function run() {
            var a = [, 1, 2, NaN, 1];
            return [
                [,].includes(),
                [, 1].includes(undefined, 1),
                a.includes(undefined, 0),
                a.includes(undefined, 1),
                a.includes(NaN, 3),
                a.includes(NaN, 4),
                a.includes(1, -1),
                a.includes(2, -2),
                a.lastIndexOf(1, 2),
                a.lastIndexOf(1, -2),
                a.lastIndexOf(1, -10)
            ].join(",");
        }
        run();
        "#,
        )
        .expect("eval");
    assert_eq!(
        value,
        ScriptValue::String("true,false,true,false,true,false,true,false,1,1,-1".into())
    );
}

#[test]
fn compiled_string_fast_paths_and_constant_bracket_folding_respect_overrides() {
    let mut doc = Document::new(ResourceLimits::default());
    let mut ctx = ScriptContext::new(ResourceLimits::default());
    let value = ctx
        .eval_script(
            &mut doc,
            r#"
        function run() {
            var s = "hello world";
            var o = { a: 10, b: 20 };
            o["a"] = o["a"] + o["b"];
            var r1 = [
                s.charCodeAt(0),
                s["charCodeAt"](6),
                s.charCodeAt(99),
                s.charAt(1),
                s.indexOf("world"),
                s.indexOf("o", 5),
                s.slice(6, 11),
                s.slice(-5),
                s.substring(5, 0),
                s.startsWith("hello"),
                s.endsWith("world"),
                s.includes("lo wo"),
                o["a"]
            ].join(",");
            var orig = String.prototype.charCodeAt;
            String.prototype.charCodeAt = function() { return 999; };
            var patched = s.charCodeAt(0);
            String.prototype.charCodeAt = orig;
            return r1 + "|" + patched;
        }
        run();
        "#,
        )
        .expect("eval");
    assert_eq!(
        value,
        ScriptValue::String("104,119,NaN,e,6,7,world,world,hello,true,true,true,30|999".into())
    );
}

#[test]
fn bytecode_char_code_at_long_string_and_negative_index() {
    let mut doc = lumen_dom::Document::new(lumen_limits::ResourceLimits::default());
    let mut ctx = ScriptContext::new(lumen_limits::ResourceLimits::default());
    let value = ctx
        .eval_script(
            &mut doc,
            r#"
        function run() {
            var s = "0123456789abcdef".repeat(20);
            var sum = 0;
            for (var i = 0; i < s.length; ++i) sum += s.charCodeAt(i);
            return [
                sum,
                s.charCodeAt(-1),
                s.charCodeAt(NaN),
                s.charCodeAt(Infinity),
                s.charAt(-1) === "",
                s.charAt(NaN),
                s.indexOf("abcdef", 16),
                s.slice(0, 4),
                s.substring(10, 14)
            ].join(",");
        }
        run();
        "#,
        )
        .expect("eval");
    assert_eq!(
        value,
        ScriptValue::String("22440,NaN,48,NaN,true,0,26,0123,abcd".into())
    );
}

#[test]
fn current_script_is_null_in_microtasks() {
    let mut doc = lumen_html::parse_html(
        r#"<!doctype html><script id="s1"></script>"#,
        &lumen_limits::ResourceLimits::default(),
    )
    .expect("parse")
    .document;
    let script_el = doc.elements_by_tag_name("script")[0];
    let mut ctx = ScriptContext::new(lumen_limits::ResourceLimits::default());
    ctx.set_current_script_element(Some(script_el));
    ctx.eval_script(
        &mut doc,
        r#"
        window.__sync = document.currentScript && document.currentScript.id;
        window.__micro = "unset";
        Promise.resolve().then(function() {
            window.__micro = document.currentScript === null ? "null" : "set";
        });
        "#,
    )
    .expect("eval");
    ctx.set_current_script_element(None);
    let res = ctx
        .eval_script(&mut doc, "window.__sync + ':' + window.__micro")
        .expect("read");
    assert_eq!(res, ScriptValue::String("s1:null".into()));
}

#[test]
fn not_a_constructor_in_try_catch_throws_type_error_without_medium_error() {
    let mut doc = lumen_dom::Document::new(lumen_limits::ResourceLimits::default());
    let mut ctx = ScriptContext::new(lumen_limits::ResourceLimits::default());
    let val = ctx
        .eval_script(
            &mut doc,
            r#"
        function run() {
            var missing = undefined;
            try {
                new missing();
                return "no-throw";
            } catch (e) {
                return e.name;
            }
        }
        run();
        "#,
        )
        .expect("eval");
    assert_eq!(val, ScriptValue::String("TypeError".into()));
}
