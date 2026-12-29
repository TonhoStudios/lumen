//! Loading of elements that scripts insert together, and time spent waiting for the network.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lumen_error::{ErrorTier, LumenError, ScopedThreadLogDir, Subsystem};
use lumen_html::parse_html;
use lumen_limits::ResourceLimits;

use crate::{ScriptContext, ScriptFetchResponse, ScriptValue};

fn answer(body: &str) -> ScriptFetchResponse {
    ScriptFetchResponse {
        status: 200,
        headers: Vec::new(),
        body: body.to_string(),
        binary_body: None,
    }
}

const INSERT: &str = "var ran = '';\
    for (const name of ['a', 'b', 'c', 'a']) {\
        const s = document.createElement('script');\
        s.src = 'https://example.test/' + name;\
        s.onload = () => { ran += '!'; };\
        document.body.appendChild(s);\
    }";

/// What ran, the most requests at once, and the addresses asked for in alphabetical order.
fn run(authorize: Option<fn() -> Result<(), LumenError>>) -> (ScriptValue, usize, Vec<String>) {
    let _logs = ScopedThreadLogDir::new_temp("parallel_loads");
    let limits = ResourceLimits::default();
    let mut doc = parse_html("<body></body>", &limits).unwrap().document;
    let mut ctx = ScriptContext::new(limits);
    let (now, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let (busy, peak, urls) = (now, Arc::clone(&most), Arc::clone(&asked));
    let wants_company = authorize.is_some_and(|authorize| authorize().is_ok());
    ctx.set_fetch_resolver(Some(Arc::new(move |_, request| {
        let count = busy.fetch_add(1, Ordering::SeqCst) + 1;
        peak.fetch_max(count, Ordering::SeqCst);
        urls.lock().unwrap().push(request.url.clone());
        let name = request.url.rsplit('/').next().unwrap_or_default();
        // The first one answers last: only after another request came in.
        let started = Instant::now();
        while wants_company
            && name == "a"
            && peak.load(Ordering::SeqCst) < 2
            && started.elapsed() < Duration::from_secs(5)
        {
            std::thread::yield_now();
        }
        busy.fetch_sub(1, Ordering::SeqCst);
        Ok(answer(&format!("ran += '{name}';")))
    })));
    if let Some(authorize) = authorize {
        ctx.enable_parallel_loads(authorize);
    }
    ctx.eval_script(&mut doc, INSERT).unwrap();
    let ran = ctx.eval_script(&mut doc, "ran").unwrap();
    let mut urls = asked.lock().unwrap().clone();
    urls.sort();
    (ran, most.load(Ordering::SeqCst), urls)
}

#[test]
fn elements_load_together_and_run_in_order() {
    let (ran, most, asked) = run(Some(|| Ok(())));
    assert_eq!(ran, ScriptValue::String("a!b!c!a!".into()));
    assert!(most >= 2, "{most}");
    // Each element still gets its own response.
    assert_eq!(asked.len(), 4);
}

#[test]
fn nothing_loads_early_without_permission() {
    let denied: fn() -> Result<(), LumenError> = || {
        Err(LumenError::new(
            ErrorTier::High,
            Subsystem::Net,
            "SANDBOX_NETWORK_DENIED",
            "no network",
        ))
    };
    for authorize in [None, Some(denied)] {
        let (ran, most, _) = run(authorize);
        assert_eq!(ran, ScriptValue::String("a!b!c!a!".into()));
        assert_eq!(most, 1);
    }
}

#[test]
fn waiting_for_the_network_is_not_script_time() {
    let _logs = ScopedThreadLogDir::new_temp("script_wait");
    let limits = ResourceLimits {
        max_script_task_ms: 1_500,
        ..ResourceLimits::default()
    };
    let mut doc = parse_html("<body></body>", &limits).unwrap().document;
    let mut ctx = ScriptContext::new(limits);
    ctx.set_fetch_resolver(Some(Arc::new(|_, _| {
        std::thread::sleep(Duration::from_millis(1_600));
        Ok(answer("late"))
    })));
    let source = "const x = new XMLHttpRequest();\
        x.open('GET', 'https://example.test/', false); x.send();\
        let n = 0; while (n < 5000) n++; x.responseText + n";
    assert_eq!(
        ctx.eval_script(&mut doc, source).unwrap(),
        ScriptValue::String("late5000".into())
    );
}

#[test]
fn nested_inserted_scripts_start_loading_before_earlier_elements_finish() {
    let _logs = ScopedThreadLogDir::new_temp("parallel_loads_nested");
    let limits = ResourceLimits::default();
    let mut doc = parse_html("<body></body>", &limits).unwrap().document;
    let mut ctx = ScriptContext::new(limits);
    let later_started = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = Arc::clone(&later_started);
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&requests);

    ctx.set_fetch_resolver(Some(Arc::new(move |_, request| {
        let name = request
            .url
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_string();
        log.lock().unwrap().push(name.clone());
        if name == "later" {
            seen.store(true, Ordering::SeqCst);
        }
        Ok(answer(&format!("ran += '{name};';")))
    })));
    ctx.enable_parallel_loads(|| Ok(()));

    // The first script inserts another one. The second script of the first batch runs before
    // that nested one, and by then the nested download must already have started.
    ctx.eval_script(
        &mut doc,
        r#"
        var ran = '';
        var first = document.createElement('script');
        first.src = 'https://example.test/first';
        first.onload = function () {
            var later = document.createElement('script');
            later.src = 'https://example.test/later';
            document.body.appendChild(later);
        };
        var second = document.createElement('script');
        second.src = 'https://example.test/second';
        document.body.appendChild(first);
        document.body.appendChild(second);
        "#,
    )
    .unwrap();

    assert_eq!(
        ctx.eval_script(&mut doc, "ran").unwrap(),
        ScriptValue::String("first;second;later;".into())
    );
    assert!(later_started.load(Ordering::SeqCst));
    let mut requested = requests.lock().unwrap().clone();
    requested.sort();
    assert_eq!(requested, vec!["first", "later", "second"]);
}

#[test]
fn changed_source_of_an_inserted_script_does_not_use_the_earlier_download() {
    let _logs = ScopedThreadLogDir::new_temp("parallel_loads_changed");
    let limits = ResourceLimits::default();
    let mut doc = parse_html("<body></body>", &limits).unwrap().document;
    let mut ctx = ScriptContext::new(limits);
    ctx.set_fetch_resolver(Some(Arc::new(|_, request| {
        let name = request.url.rsplit('/').next().unwrap_or_default();
        if name == "broken" {
            return Ok(ScriptFetchResponse {
                status: 404,
                headers: Vec::new(),
                body: String::new(),
                binary_body: None,
            });
        }
        Ok(answer(&format!("ran += '{name};';")))
    })));
    ctx.enable_parallel_loads(|| Ok(()));
    ctx.eval_script(
        &mut doc,
        r#"
        var ran = '';
        for (var i = 0; i < 20; i++) {
            var s = document.createElement('script');
            s.src = 'https://example.test/s' + i;
            document.body.appendChild(s);
            if (i === 0) { s.setAttribute('src', 'https://example.test/changed'); }
        }
        var bad = document.createElement('script');
        bad.src = 'https://example.test/broken';
        bad.onerror = function () { ran += 'error;'; };
        document.body.appendChild(bad);
        "#,
    )
    .unwrap();
    let ran = ctx.eval_script(&mut doc, "ran").unwrap().to_js_string();
    let mut expected = String::from("changed;");
    for i in 1..20 {
        expected.push_str(&format!("s{i};"));
    }
    expected.push_str("error;");
    assert_eq!(ran, expected);
}
