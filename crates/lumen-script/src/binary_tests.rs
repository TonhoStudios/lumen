//! Tests of `ArrayBuffer`, typed arrays, `DataView` and the binary bodies built on them.
use std::sync::Arc;

use lumen_dom::Document;
use lumen_limits::ResourceLimits;

use crate::{ScriptContext, ScriptFetchResponse, ScriptValue};

fn context() -> (ScriptContext, Document) {
    let limits = ResourceLimits::browsing();
    let mut ctx = ScriptContext::new(limits);
    ctx.set_location_href("https://example.com/app/");
    (ctx, Document::new(limits))
}

fn show(result: Result<ScriptValue, lumen_error::LumenError>) -> String {
    match result {
        Ok(ScriptValue::String(text)) => text.to_string(),
        Ok(other) => format!("{other:?}"),
        Err(err) => format!("error: {}", err.message),
    }
}

fn run(source: &str) -> String {
    let (mut ctx, mut doc) = context();
    show(ctx.eval_script(&mut doc, source))
}

#[test]
fn typed_searches_use_only_the_view_and_resolve_offsets_before_reading() {
    let value = run(r#"
        let data = new Uint8Array([9,3,1,3,7,9]);
        let v = data.subarray(1,5);
        let from = {valueOf() { data[2] = 8; return 1 }};
        [v.indexOf(9), v.lastIndexOf(9), v.includes(9), v.indexOf(3,1),
         v.indexOf(3,-0.5), v.indexOf(3,-2), v.lastIndexOf(3,-2),
         v.lastIndexOf(3,-5), v.lastIndexOf(3,undefined), v.indexOf(3,Infinity),
         v.lastIndexOf(3,Infinity), v.lastIndexOf(3,-Infinity), v.includes(3,-Infinity),
         v.includes('3'), v.indexOf(259), v.indexOf(3.2), v.indexOf(8,from),
         v.subarray(1,1).includes(8), v.lastIndexOf(3,NaN)].join()
    "#);
    assert_eq!(
        value,
        "-1,-1,false,2,0,2,2,-1,0,-1,2,-1,true,false,-1,-1,1,false,0"
    );
}

#[test]
fn typed_searches_preserve_numeric_equality_across_blocks() {
    let value = run(r#"
        let floats = new Float32Array(200);
        floats[64] = -0; floats[65] = NaN; floats[134] = 0.1;
        let wide = new Float64Array([1, NaN, -0, Infinity]);
        let ints = new BigInt64Array([-1n, 1n]);
        let unsigned = new BigUint64Array(ints.buffer);
        [floats.includes(NaN), floats.indexOf(NaN), floats.lastIndexOf(NaN),
         floats.indexOf(0,64), floats.indexOf(0.1), floats.indexOf(floats[134]),
         floats.lastIndexOf(floats[134]), wide.includes(NaN), wide.lastIndexOf(0),
         wide.indexOf(Infinity), ints.indexOf(-1n), ints.indexOf(1),
         unsigned.includes(-1n), unsigned.indexOf(2n**64n-1n), ints.indexOf(2n**64n+1n),
         new Int8Array([-1]).indexOf(-1), new Uint8ClampedArray([256]).includes(256)].join()
    "#);
    assert_eq!(
        value,
        "true,-1,-1,64,-1,134,134,true,2,3,0,-1,false,0,-1,0,false"
    );
}

#[test]
fn typed_slices_are_independent_and_invalid_views_fail_cleanly() {
    let value = run(r#"
        let data = new Uint16Array([9,10,11,12,13]);
        let v = data.subarray(1,4), a = v.slice(1,-1);
        let b = new Uint16Array(data.buffer.slice(4,6));
        data[2] = 0;
        function error(f) { try { f(); return 'none' } catch(e) { return e.name; } }
        let out = [a.length, a[0], b[0], v.slice(2,0).length,
                   error(()=>v.indexOf(10,1n)), error(()=>v.includes(11,Symbol()))];
        data.buffer.resize(2);
        out.push(error(()=>v.slice()),error(()=>v.lastIndexOf(0)));
        out.join()
    "#);
    assert_eq!(value, "1,11,11,0,TypeError,TypeError,TypeError,TypeError");
}

#[test]
fn searching_many_records_in_one_chunk_keeps_a_bounded_heap() {
    let limits = ResourceLimits {
        max_script_heap_bytes: 128 * 1024,
        max_script_steps: 100_000,
        ..ResourceLimits::strict_for_tests()
    };
    let mut ctx = ScriptContext::new(limits);
    let mut doc = Document::new(limits);
    let value = ctx
        .eval_script(
            &mut doc,
            r#"
        let bytes = new Uint8Array(65536);
        for (let i=255; i<bytes.length; i+=256) bytes[i]=10;
        let n=0;
        for (let i=0; i<bytes.length;) {
            let next=bytes.indexOf(10,i);
            if (next<0) break;
            n++; i=next+1;
        }
        n
    "#,
        )
        .unwrap();
    assert_eq!(value, ScriptValue::Number(256.0));
    assert!(ctx.heap_bytes_used() < 96 * 1024);
}

#[test]
fn typed_array_scans_charge_only_blocks_actually_examined() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("typed_search_limit");
    let limits = ResourceLimits {
        max_script_heap_bytes: 512 * 1024,
        max_script_steps: 128,
        ..ResourceLimits::strict_for_tests()
    };
    let mut ctx = ScriptContext::new(limits);
    let mut doc = Document::new(limits);
    assert_eq!(
        ctx.eval_script(&mut doc, "var a = new Uint8Array(131072); a.indexOf(0)")
            .unwrap(),
        ScriptValue::Number(0.0)
    );
    let err = ctx.eval_script(&mut doc, "a.includes(1)").unwrap_err();
    assert_eq!(err.code, "SCRIPT_STEPS");
}

#[test]
fn views_share_the_bytes_of_their_buffer() {
    let value = run(
        "var b = new ArrayBuffer(8), bytes = new Uint8Array(b), words = new Uint16Array(b, 2, 2); \
         words[0] = 0x1ff; bytes[0] = -1; bytes[1] = 1.9; bytes[99] = 5; \
         [bytes.join(), words.byteOffset, words.buffer === b, bytes.subarray(2, 4).length, \
          bytes.slice(2, 4).buffer === b, b.byteLength, bytes[99], 99 in bytes, \
          new DataView(b).getUint16(2), new DataView(b).getUint16(2, true)].join('|')",
    );
    assert_eq!(
        value,
        "255,1,255,1,0,0,0,0|2|true|2|false|8||false|65281|511"
    );
}

#[test]
fn typed_arrays_have_the_methods_and_statics_of_their_type() {
    let value = run("var a = Uint8Array.from([3, 300, 1]), f = Float64Array.of(10, 9, 1); \
         a.set([7], 2); \
         [a.join(), a.map(function (x) { return x * 100; }).join(), a.filter(Boolean) instanceof Uint8Array, \
          f.sort().join(), Array.from(f.keys()).join(), [...a].length, a.BYTES_PER_ELEMENT, \
          Int32Array.BYTES_PER_ELEMENT, Array.isArray(a), ArrayBuffer.isView(a), ArrayBuffer.isView(a.buffer), \
          Object.prototype.toString.call(a), Object.getPrototypeOf(Uint8Array) === Object.getPrototypeOf(Int8Array), \
          a.constructor === Uint8Array, JSON.stringify(a), a.indexOf(44), a.fill(9, 1).join()].join('|')");
    assert_eq!(
        value,
        "3,44,7|44,48,188|true|1,9,10|0,1,2|3|1|4|false|true|false|[object Uint8Array]|true|true|\
         {\"0\":3,\"1\":44,\"2\":7}|1|3,9,9"
    );
}

#[test]
fn bad_lengths_and_offsets_are_range_errors() {
    let value = run("var b = new ArrayBuffer(8); [\
         function () { new Uint32Array(b, 1); }, function () { new Uint32Array(b, 4, 2); }, \
         function () { new Uint8Array(-1); }, function () { new ArrayBuffer(1e15); }, \
         function () { new DataView(b).getUint32(6); }, function () { new DataView(b).setInt8(-1, 0); }, \
         function () { new Uint8Array(2).set([1, 2, 3]); }, function () { new DataView({}); }, \
         function () { new BigInt64Array([1]); }, \
         function () { Uint8Array.prototype.slice.call({}); }\
         ].map(function (f) { try { f(); return 'none'; } catch (e) { return e.name; } }).join()");
    assert_eq!(
        value,
        "RangeError,RangeError,RangeError,RangeError,RangeError,RangeError,RangeError,\
         TypeError,TypeError,TypeError"
    );
}

#[test]
fn bigint_arrays_hold_bigints_and_wrap() {
    let value = run(
        "var a = new BigInt64Array([2n ** 63n, -1n]), u = new BigUint64Array(a.buffer); \
         [a[0], a[1], u[1], typeof a[0]].join()",
    );
    assert_eq!(value, "-9223372036854775808,-1,18446744073709551615,bigint");
}

#[test]
fn function_subclasses_and_classes_extend_typed_arrays() {
    // Bundled Node code makes its `Buffer` by giving a Uint8Array another prototype.
    let value = run("function Buf(n) { var b = new Uint8Array(n); Object.setPrototypeOf(b, Buf.prototype); return b; } \
         Object.setPrototypeOf(Buf.prototype, Uint8Array.prototype); \
         Buf.prototype.first = function () { return this[0]; }; \
         var b = Buf(2); b[0] = 300; \
         class Sub extends Uint8Array { total() { return this.reduce(function (a, c) { return a + c; }, 0); } } \
         var s = new Sub([1, 2, 3]); s[0] = 257; \
         [b.first(), b instanceof Buf, b instanceof Uint8Array, b.length, s.total(), s.length, s instanceof Uint8Array].join()");
    assert_eq!(value, "44,true,true,2,6,3,true");
}

#[test]
fn text_is_encoded_and_decoded_as_bytes() {
    let value = run("var bytes = new TextEncoder().encode('é€'), small = new Uint8Array(4); \
         var into = new TextEncoder().encodeInto('é€', small); \
         var strict; try { new TextDecoder('utf-8', { fatal: true }).decode(new Uint8Array([255])); } catch (e) { strict = e.name; } \
         var label; try { new TextDecoder('nope'); } catch (e) { label = e.name; } \
         [bytes.join(), bytes instanceof Uint8Array, new TextDecoder().decode(bytes.buffer), into.read, into.written, \
          new TextDecoder('latin1').decode(new Uint8Array([233, 128])), \
          new TextDecoder('utf-16le').decode(new Uint8Array([65, 0, 172, 32])), strict, label].join('|')");
    assert_eq!(
        value,
        "195,169,226,130,172|true|é€|1|2|é€|A€|TypeError|RangeError"
    );
}

#[test]
fn arrays_kept_only_by_a_view_survive_collection() {
    let (mut ctx, mut doc) = context();
    let value = show(ctx.eval_script(
        &mut doc,
        "var held = new Uint8Array(4); held.note = { list: [1, 2] }; held[1] = 7; \
         for (var i = 0; i < 40; i++) { new Uint8Array(8 * 1024 * 1024); } \
         held.note.list.join() + held.join()",
    ));
    // 320 MB in all: the buffers no longer in use must be given back.
    assert_eq!(value, "1,20,7,0,0");
}

#[test]
fn binary_bodies_keep_their_bytes() {
    let (mut ctx, mut doc) = context();
    ctx.set_fetch_resolver(Some(Arc::new(|_, request| {
        let mut bytes = vec![0, 255, 128];
        bytes.extend(request.body.clone().unwrap_or_default());
        Ok(ScriptFetchResponse::from_bytes(200, Vec::new(), bytes))
    })));
    let source = "var out = []; \
         fetch('/a', { method: 'POST', body: new Uint8Array([254, 1]) }) \
           .then(function (r) { return r.arrayBuffer(); }) \
           .then(function (b) { out.push(new Uint8Array(b).join()); }); \
         fetch('/b').then(function (r) { return r.blob(); }).then(function (b) { \
           out.push(b.size); return new Blob([b, 'x']).slice(1, 4).bytes(); }) \
           .then(function (b) { out.push(b.join()); }); \
         var x = new XMLHttpRequest(); x.open('GET', '/c'); x.responseType = 'arraybuffer'; \
         x.onload = function () { out.push('xhr ' + new Uint8Array(x.response).join()); }; x.send();";
    ctx.eval_script(&mut doc, source).unwrap();
    for _ in 0..8 {
        let _ = ctx.tick_timers(&mut doc, 100);
    }
    let value = show(ctx.eval_script(&mut doc, "out.sort().join('|')"));
    assert_eq!(value, "0,255,128,254,1|255,128,120|3|xhr 0,255,128");
}

#[test]
fn a_constructor_can_return_a_buffer_in_place_of_its_instance() {
    // Polyfills wrap the native constructor this way.
    let value = run("var Native = ArrayBuffer; \
         function Wrapped(length) { return new Native(length); } \
         Wrapped.prototype = Native.prototype; \
         class Held { constructor() { return new Uint8Array([1, 2]); } } \
         var view = new DataView(new Wrapped(2)); view.setInt8(1, 2147483649); \
         [view.byteLength, view.getInt8(1), new Held().join()].join('|')");
    assert_eq!(value, "2|1|1,2");
}

#[test]
fn buffers_need_new_and_their_getters_need_a_buffer() {
    let value = run(
        "function name(f) { try { f(); return 'none'; } catch (e) { return e.name; } } \
         class Sub extends Uint8Array {} \
         var get = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'byteLength').get; \
         [name(function () { ArrayBuffer(1); }), name(function () { Uint8Array(1); }), \
          name(function () { return get.call({}); }), \
          name(function () { return Object.create(ArrayBuffer.prototype).byteLength; }), \
          get.call(new ArrayBuffer(3)), new Sub(4).length, \
          Reflect.construct(Uint8Array, [5]).length].join('|')",
    );
    assert_eq!(value, "TypeError|TypeError|TypeError|TypeError|3|4|5");
}
