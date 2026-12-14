//! Tests for runtime built-ins current application bundles expect: `crypto`, `BigInt`,
//! `Set.prototype.entries` and `document.currentScript`.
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
    ScriptValue::String(value.to_string())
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
fn intl_supported_locales_of_lists_english_locales() {
    let value = run(
        "[Intl.NumberFormat.supportedLocalesOf(['en-US', 'pt-BR', 'en']).join('|'), \
          Intl.DateTimeFormat.supportedLocalesOf('fr').length].join();",
    );
    assert_eq!(value, text("en-US|en,0"));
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
