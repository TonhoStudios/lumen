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
