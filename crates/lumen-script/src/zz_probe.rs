use lumen_limits::ResourceLimits;
#[test]
fn zz_eval() {
    let Ok(code) = std::env::var("LUMEN_PROBE_JS") else { return };
    let limits = ResourceLimits::browsing();
    let mut doc = lumen_dom::Document::new(limits);
    let mut ctx = crate::ScriptContext::new(limits);
    for snippet in code.split("@@") {
        let r = ctx.eval_script(&mut doc, snippet);
        println!("{snippet} => {:?}", r.map(|v| v.to_js_string()));
    }
}
