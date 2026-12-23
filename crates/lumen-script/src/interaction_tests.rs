//! Tests of uncaught errors as pages see them, of synthetic clicks and of forms that scripts
//! submit.
use lumen_dom::{Document, NodeId};
use lumen_limits::ResourceLimits;

use crate::{FormSubmission, PageNavigation, ScriptContext, ScriptValue};

fn page(body: &str) -> (ScriptContext, Document) {
    let limits = ResourceLimits::browsing();
    let doc = lumen_html::parse_html(&format!("<html><body>{body}</body></html>"), &limits)
        .unwrap()
        .document;
    let mut ctx = ScriptContext::new(limits);
    ctx.set_origin("https://example.com");
    ctx.set_location_href("https://example.com/app/index.html");
    (ctx, doc)
}

fn eval(ctx: &mut ScriptContext, doc: &mut Document, source: &str) -> String {
    match ctx.eval_script(doc, source) {
        Ok(ScriptValue::String(text)) => text.to_string(),
        Ok(other) => format!("{other:?}"),
        Err(err) => format!("error: {}", err.message),
    }
}

/// The value of `source` in a page with `body`, as text.
fn run(body: &str, source: &str) -> String {
    let (mut ctx, mut doc) = page(body);
    eval(
        &mut ctx,
        &mut doc,
        &format!("String((() => {{ {source} }})())"),
    )
}

/// What the page asked to load after `source` ran.
fn asked(body: &str, source: &str) -> Option<PageNavigation> {
    let (mut ctx, mut doc) = page(body);
    let result = eval(&mut ctx, &mut doc, &format!("{source}; ''"));
    assert_eq!(result, "", "{source}");
    ctx.take_navigation()
}

fn form(navigation: Option<PageNavigation>) -> FormSubmission {
    match navigation {
        Some(PageNavigation::Form(form)) => form,
        other => panic!("expected a form submission, got {other:?}"),
    }
}

fn body_of(form: &FormSubmission) -> String {
    String::from_utf8(form.body.clone().expect("a body")).unwrap()
}

fn by_id(doc: &Document, id: &str) -> NodeId {
    doc.get_element_by_id(id).unwrap()
}

// ---- Uncaught errors -------------------------------------------------------------------

#[test]
fn onerror_gets_five_arguments_and_true_handles_the_error() {
    let (mut ctx, mut doc) = page("");
    eval(
        &mut ctx,
        &mut doc,
        "var seen = []; window.onerror = function () { seen.push([].slice.call(arguments)); return true; };",
    );
    let thrown = ctx.eval_script(&mut doc, "var mine = new TypeError('broken'); throw mine;");
    assert!(thrown.is_ok(), "{thrown:?}");
    assert_eq!(
        eval(
            &mut ctx,
            &mut doc,
            "var a = seen[0]; [seen.length, a.length, a[0], a[1], typeof a[2], typeof a[3], a[4] === mine].join('|')"
        ),
        "1|5|Uncaught TypeError: broken|https://example.com/app/index.html|number|number|true"
    );
}

#[test]
fn an_error_that_no_handler_cancels_is_still_reported() {
    let (mut ctx, mut doc) = page("");
    eval(
        &mut ctx,
        &mut doc,
        "var n = 0; window.onerror = function () { n++; return false; };",
    );
    let err = ctx
        .eval_script(&mut doc, "throw new Error('kept')")
        .unwrap_err();
    assert!(err.message.contains("kept"), "{}", err.message);
    assert_eq!(eval(&mut ctx, &mut doc, "String(n)"), "1");
}

#[test]
fn error_listeners_hear_about_scripts_timers_and_listeners() {
    let (mut ctx, mut doc) = page("<p id=p>");
    eval(
        &mut ctx,
        &mut doc,
        "var seen = []; addEventListener('error', function (e) { \
           seen.push(e instanceof ErrorEvent && e.target === window ? e.error.message : 'bad'); e.preventDefault(); });\
         p.addEventListener('ping', function () { throw new Error('listener'); });\
         setTimeout(function () { throw new Error('timer'); }, 5);",
    );
    ctx.eval_script(&mut doc, "p.dispatchEvent(new Event('ping')); null.x")
        .unwrap();
    ctx.tick_timers(&mut doc, 10).unwrap();
    let seen = eval(
        &mut ctx,
        &mut doc,
        "seen.length + ':' + seen[0] + ':' + seen[2]",
    );
    assert_eq!(seen, "3:listener:timer");
}

#[test]
fn a_handler_that_throws_is_not_called_for_its_own_error() {
    let (mut ctx, mut doc) = page("");
    eval(
        &mut ctx,
        &mut doc,
        "var n = 0; window.onerror = function () { n++; throw new Error('again'); };\
         addEventListener('error', function () { n += 10; throw new Error('and again'); });",
    );
    let err = ctx
        .eval_script(&mut doc, "throw new Error('first')")
        .unwrap_err();
    assert!(err.message.contains("first"), "{}", err.message);
    assert_eq!(eval(&mut ctx, &mut doc, "String(n)"), "11");
    // The guard ends with the event.
    ctx.eval_script(&mut doc, "throw new Error('second')")
        .unwrap_err();
    assert_eq!(eval(&mut ctx, &mut doc, "String(n)"), "22");
}

#[test]
fn errors_of_scripts_of_other_origins_say_nothing() {
    let (mut ctx, mut doc) = page("");
    eval(
        &mut ctx,
        &mut doc,
        "var seen = '', rejected = 0; window.onerror = function () { seen = JSON.stringify([].slice.call(arguments)); return true; };\
         addEventListener('unhandledrejection', function () { rejected++; });",
    );
    ctx.set_next_script_source("https://cdn.example/lib.js");
    ctx.eval_script(
        &mut doc,
        "Promise.reject(new Error('secret')); throw new Error('secret')",
    )
    .unwrap();
    assert_eq!(
        eval(&mut ctx, &mut doc, "seen + rejected"),
        "[\"Script error.\",\"\",0,0,null]0"
    );
    ctx.set_next_script_source("/own.js");
    ctx.eval_script(&mut doc, "throw new Error('open')")
        .unwrap();
    assert_eq!(
        eval(&mut ctx, &mut doc, "JSON.parse(seen).slice(0, 2).join(' ')"),
        "Uncaught Error: open https://example.com/own.js"
    );
}

#[test]
fn a_syntax_error_reaches_onerror_with_its_place() {
    let (mut ctx, mut doc) = page("");
    eval(
        &mut ctx,
        &mut doc,
        "var at = ''; window.onerror = function (m, u, l, c, e) { at = l + ' ' + (e instanceof SyntaxError); return true; };",
    );
    ctx.eval_script(&mut doc, "var a = 1;\nvar = 2;").unwrap();
    assert_eq!(eval(&mut ctx, &mut doc, "at"), "2 true");
}

#[test]
fn an_exception_of_a_module_reaches_the_window() {
    let (mut ctx, mut doc) = page("");
    eval(
        &mut ctx,
        &mut doc,
        "var got; addEventListener('error', function (e) { got = e.error; e.preventDefault(); });",
    );
    ctx.eval_module(&mut doc, "throw new RangeError('mod')", None)
        .unwrap();
    assert_eq!(eval(&mut ctx, &mut doc, "String(got)"), "RangeError: mod");
}

#[test]
fn unhandled_rejections_are_told_once_and_can_be_cancelled() {
    let (mut ctx, mut doc) = page("");
    eval(
        &mut ctx,
        &mut doc,
        "var seen = []; window.onunhandledrejection = function (e) { \
           seen.push(e instanceof PromiseRejectionEvent, e.promise === p, e.reason); e.preventDefault(); };\
         window.onrejectionhandled = function (e) { seen.push('late', e.promise === p); };\
         Promise.reject('dealt with').catch(function () {});\
         var p = Promise.reject('why');",
    );
    assert_eq!(eval(&mut ctx, &mut doc, "seen.join()"), "true,true,why");
    eval(&mut ctx, &mut doc, "p.catch(function () {}); 0");
    assert_eq!(
        eval(&mut ctx, &mut doc, "seen.join()"),
        "true,true,why,late,true"
    );
}

#[test]
fn a_rejection_handler_that_rejects_does_not_run_forever() {
    let (mut ctx, mut doc) = page("");
    eval(
        &mut ctx,
        &mut doc,
        "var n = 0; addEventListener('unhandledrejection', function () { n++; Promise.reject(n); }); Promise.reject(0); 0",
    );
    let calls: f64 = eval(&mut ctx, &mut doc, "String(n)").parse().unwrap();
    assert!((1.0..100.0).contains(&calls), "{calls}");
}

// ---- Clicks ----------------------------------------------------------------------------

#[test]
fn a_synthetic_click_checks_boxes_before_the_listeners_and_undoes_it() {
    let log = "var out = []; var tell = function (e) { out.push(e.type + c.checked); };\
        ['click', 'input', 'change'].forEach(function (t) { c.addEventListener(t, tell); });";
    let html = "<input type=checkbox id=c>";
    assert_eq!(
        run(html, &format!("{log} c.dispatchEvent(new MouseEvent('click', {{ bubbles: true, cancelable: true }})); return out")),
        "clicktrue,inputtrue,changetrue"
    );
    assert_eq!(
        run(html, &format!("{log} c.addEventListener('click', function (e) {{ e.preventDefault(); }}); c.dispatchEvent(new MouseEvent('click', {{ cancelable: true }})); out.push(c.checked); return out")),
        "clicktrue,false"
    );
    assert_eq!(
        run(html, &format!("{log} c.click(); return out")),
        "clicktrue,inputtrue,changetrue"
    );
}

#[test]
fn only_mouse_events_called_click_activate() {
    let html = "<input type=checkbox id=c><a id=a href=/x>x</a>";
    assert_eq!(
        run(
            html,
            "c.dispatchEvent(new Event('click')); var first = c.checked;\
             c.dispatchEvent(new MouseEvent('mousedown')); var second = c.checked;\
             c.dispatchEvent(new PointerEvent('click')); return [first, second, c.checked]"
        ),
        "false,false,true"
    );
    assert_eq!(
        asked(
            html,
            "a.dispatchEvent(new CustomEvent('click', { bubbles: true }))"
        ),
        None
    );
    assert_eq!(
        run(
            html,
            "var e = document.createEvent('MouseEvents'); e.initMouseEvent('click', true, true, window, 1, 0, 0, 5, 6);\
             c.dispatchEvent(e); return [e instanceof MouseEvent, e.clientY, c.checked]"
        ),
        "true,6,true"
    );
}

#[test]
fn a_cancelled_radio_click_gives_the_choice_back() {
    let html = "<form><input type=radio name=g id=x checked><input type=radio name=g id=y></form>";
    assert_eq!(
        run(html, "y.onclick = function () { return false; }; y.dispatchEvent(new MouseEvent('click', { cancelable: true })); return [x.checked, y.checked]"),
        "true,false"
    );
    assert_eq!(
        run(
            html,
            "y.dispatchEvent(new MouseEvent('click')); return [x.checked, y.checked]"
        ),
        "false,true"
    );
}

#[test]
fn a_synthetic_click_on_a_link_asks_for_its_page() {
    let html = "<a id=a href='next?q=1'><b id=b>go</b></a>";
    let link = Some(PageNavigation::Link {
        href: "next?q=1".into(),
        url: Some("https://example.com/app/next?q=1".into()),
        policy: None,
    });
    let bubbling = "b.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }))";
    assert_eq!(asked(html, bubbling), link);
    assert_eq!(asked(html, "a.click()"), link);
    // Without bubbling only the target itself can be activated.
    assert_eq!(
        asked(html, "b.dispatchEvent(new MouseEvent('click'))"),
        None
    );
    assert_eq!(
        asked(
            html,
            &format!(
                "a.addEventListener('click', function (e) {{ e.preventDefault(); }}); {bubbling}"
            )
        ),
        None
    );
}

#[test]
fn links_and_forms_carry_their_own_referrer_policy() {
    use lumen_url::ReferrerPolicy;
    let policy = |html: &str, source: &str| match asked(html, source) {
        Some(PageNavigation::Link { policy, .. }) => policy,
        Some(PageNavigation::Form(form)) => form.policy,
        other => panic!("no navigation: {other:?}"),
    };
    let none = Some(ReferrerPolicy::NoReferrer);
    let link = |attrs: &str| format!("<a id=a href=/next {attrs}>x</a>");
    assert_eq!(
        policy(&link("referrerpolicy=origin"), "a.click()"),
        Some(ReferrerPolicy::Origin)
    );
    assert_eq!(
        policy(
            &link("rel='nofollow NoReferrer' referrerpolicy=origin"),
            "a.click()"
        ),
        none
    );
    assert_eq!(policy(&link("referrerpolicy=bogus"), "a.click()"), None);
    for method in ["get", "post"] {
        let form =
            |attrs: &str| format!("<form id=a method={method} {attrs}><input name=q></form>");
        assert_eq!(policy(&form("rel=noreferrer"), "a.submit()"), none);
        assert_eq!(policy(&form("referrerpolicy=origin"), "a.submit()"), None);
    }
}

#[test]
fn a_script_opens_another_window_only_after_a_click_of_the_user() {
    let html = "<a id=a href=/other target=_blank>x</a><button id=b type=button onclick='a.click()'>b</button>";
    assert_eq!(asked(html, "a.click()"), None);
    let (mut ctx, mut doc) = page(html);
    let button = by_id(&doc, "b");
    ctx.click(&mut doc, button).unwrap();
    assert!(matches!(
        ctx.take_navigation(),
        Some(PageNavigation::Link { .. })
    ));
}

#[test]
fn a_link_to_a_part_of_the_page_changes_the_address_only() {
    let (mut ctx, mut doc) = page("<a id=a href='#part'>x</a>");
    eval(
        &mut ctx,
        &mut doc,
        "var seen = ''; onhashchange = function (e) { seen = e.oldURL + ' ' + e.newURL; }; a.click(); 0",
    );
    assert_eq!(
        ctx.take_navigation(),
        Some(PageNavigation::Fragment("part".into()))
    );
    ctx.tick_timers(&mut doc, 1).unwrap();
    assert_eq!(
        eval(&mut ctx, &mut doc, "location.hash + ' ' + seen"),
        "#part https://example.com/app/index.html https://example.com/app/index.html#part"
    );
}

#[test]
fn labels_and_summaries_answer_synthetic_clicks() {
    let html = "<label id=l>name <input type=checkbox id=c></label>\
        <details id=d><summary id=s>more</summary>text</details>";
    assert_eq!(
        run(html, "var n = 0; c.addEventListener('click', function () { n++; }); l.dispatchEvent(new MouseEvent('click', { bubbles: true })); return [c.checked, n]"),
        "true,1"
    );
    let (mut ctx, mut doc) = page(html);
    eval(
        &mut ctx,
        &mut doc,
        "var t = 0; d.ontoggle = function () { t++; }; s.dispatchEvent(new MouseEvent('click', { bubbles: true })); 0",
    );
    ctx.tick_timers(&mut doc, 1).unwrap();
    assert_eq!(eval(&mut ctx, &mut doc, "d.open + ' ' + t"), "true 1");
}

#[test]
fn a_click_of_the_user_takes_the_same_steps() {
    let (mut ctx, mut doc) = page("<input type=checkbox id=c><button id=b disabled>x</button>");
    eval(
        &mut ctx,
        &mut doc,
        "var out = []; ['click', 'input', 'change'].forEach(function (t) { c.addEventListener(t, function () { out.push(t + c.checked); }); });\
         b.addEventListener('click', function () { out.push('disabled'); }); 0",
    );
    let (check, button) = (by_id(&doc, "c"), by_id(&doc, "b"));
    let outcome = ctx.click(&mut doc, check).unwrap();
    assert_eq!((outcome.prevented, outcome.checked), (false, vec![check]));
    assert!(ctx.click(&mut doc, button).unwrap().prevented);
    assert_eq!(
        eval(&mut ctx, &mut doc, "out.join()"),
        "clicktrue,inputtrue,changetrue"
    );
}

// ---- Forms -----------------------------------------------------------------------------

const POST_FORM: &str = "<form id=f method=post action='/send?keep=1'>\
    <input name=a value='x y&z'><textarea name=t>one\ntwo</textarea>\
    <input name=off value=1 disabled><fieldset disabled><input name=in value=1></fieldset>\
    <input type=checkbox name=c checked><input type=checkbox name=e value='' checked>\
    <button id=b name=go value=now>send</button></form>";

#[test]
fn a_script_submits_a_post_form() {
    let sent = form(asked(
        POST_FORM,
        "f.addEventListener('submit', function () { throw new Error('no event for submit()'); }); f.submit()",
    ));
    assert_eq!(sent.url, "https://example.com/send?keep=1");
    assert_eq!(sent.content_type, "application/x-www-form-urlencoded");
    assert_eq!(body_of(&sent), "a=x+y%26z&t=one%0D%0Atwo&c=on&e=");
}

#[test]
fn request_submit_and_a_synthetic_click_name_the_submitter() {
    let listen = "var who; f.addEventListener('submit', function (e) { if (!(e instanceof SubmitEvent) || e.submitter !== b) throw new Error('submitter'); });";
    for act in [
        "f.requestSubmit(b)",
        "b.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }))",
        "b.click()",
    ] {
        let sent = form(asked(POST_FORM, &format!("{listen} {act}")));
        assert!(body_of(&sent).ends_with("&e=&go=now"), "{act}");
    }
    assert_eq!(
        asked(
            POST_FORM,
            "f.addEventListener('submit', function (e) { e.preventDefault(); }); b.click()"
        ),
        None
    );
}

#[test]
fn request_submit_refuses_a_wrong_submitter() {
    let html = "<form id=f><input id=i></form><form><button id=o></button></form>";
    let tried = |by: &str| {
        run(
            html,
            &format!("try {{ f.requestSubmit({by}) }} catch (e) {{ return e.name }}"),
        )
    };
    assert_eq!(tried("i"), "TypeError");
    assert_eq!(tried("o"), "NotFoundError");
}

#[test]
fn an_invalid_form_is_not_submitted_unless_validation_is_off() {
    let html = "<form id=f method=post action=/s><input id=i name=i required><button id=b>x</button><button id=n formnovalidate>y</button></form>";
    let (mut ctx, mut doc) = page(html);
    eval(
        &mut ctx,
        &mut doc,
        "var out = []; i.addEventListener('invalid', function () { out.push('invalid'); }); f.addEventListener('submit', function () { out.push('submit'); }); b.click(); 0",
    );
    assert_eq!(ctx.take_navigation(), None);
    assert_eq!(ctx.take_focus_request(), Some(by_id(&doc, "i")));
    assert_eq!(eval(&mut ctx, &mut doc, "out.join()"), "invalid");
    assert_eq!(body_of(&form(asked(html, "n.click()"))), "i=");
    assert_eq!(body_of(&form(asked(html, "f.submit()"))), "i=");
}

#[test]
fn the_submitter_overrides_how_the_form_is_sent() {
    let html = "<form id=f method=post action=/s><input name=q value='a b'><button id=b formmethod=get formaction='/find?old=1#top' name=s value=1>x</button></form>";
    let sent = form(asked(html, "b.click()"));
    assert_eq!(sent.url, "https://example.com/find?q=a+b&s=1#top");
    assert_eq!(sent.body, None);
}

#[test]
fn multipart_and_plain_text_forms_have_their_own_encodings() {
    let html = |kind: &str| {
        format!("<form id=f method=post enctype='{kind}' action=/s><input name='a\"b' value='v'><input type=file name=up></form>")
    };
    let sent = form(asked(&html("multipart/form-data"), "f.submit()"));
    let mark = sent
        .content_type
        .strip_prefix("multipart/form-data; boundary=")
        .unwrap();
    assert_eq!(
        body_of(&sent),
        format!(
            "--{mark}\r\nContent-Disposition: form-data; name=\"a%22b\"\r\n\r\nv\r\n\
             --{mark}\r\nContent-Disposition: form-data; name=\"up\"; filename=\"\"\r\n\
             Content-Type: application/octet-stream\r\n\r\n\r\n--{mark}--\r\n"
        )
    );
    let sent = form(asked(&html("text/plain"), "f.submit()"));
    assert_eq!(sent.content_type, "text/plain");
    assert_eq!(body_of(&sent), "a\"b=v\r\nup=\r\n");
}

#[test]
fn a_dialog_form_closes_its_dialog() {
    let html =
        "<dialog id=d open><form method=dialog><button id=b value=yes>ok</button></form></dialog>";
    assert_eq!(
        run(html, "b.click(); return d.open + d.returnValue"),
        "falseyes"
    );
    assert_eq!(asked(html, "b.click()"), None);
}

#[test]
fn a_form_out_of_the_document_or_within_its_own_submit_event_is_not_sent_twice() {
    assert_eq!(
        asked("", "var f = document.createElement('form'); f.method = 'post'; f.action = '/s'; f.submit()"),
        None
    );
    assert_eq!(
        run(POST_FORM, "var n = 0; f.addEventListener('submit', function () { n++; f.requestSubmit(); }); f.requestSubmit(); return n"),
        "1"
    );
}

#[test]
fn a_formdata_listener_changes_what_is_sent() {
    let sent = form(asked(
        "<form id=f method=post action=/s><input name=a value=1></form>",
        "f.addEventListener('formdata', function (e) { e.formData.append('b', '2'); }); f.submit()",
    ));
    assert_eq!(body_of(&sent), "a=1&b=2");
}

#[test]
fn the_functions_of_the_engine_are_not_visible_to_the_page() {
    assert_eq!(run("", "return typeof __lib_host"), "undefined");
}

#[test]
fn the_keys_of_a_string_object_are_its_characters() {
    assert_eq!(
        run("", "class S extends String {} var s = new S('ab'); s.extra = 1;\
             return [Object.keys(s), Object.keys(new String('xy')), Object.getOwnPropertyNames(s), Object.entries(s).length, 1 in s, s.hasOwnProperty('0')].join('|')"),
        "0,1,extra|0,1|0,1,length,extra|3|true|true"
    );
}

#[test]
fn a_select_is_worth_its_chosen_option_with_or_without_value_attributes() {
    let html =
        "<form id=f><select id=s name=s><option id=o> one\n1 <option value=2>two</select></form>";
    let sent = "[...new FormData(f)][0].join('=')";
    assert_eq!(
        run(
            html,
            &format!("return [s.value, o.value, {sent}].join('|')")
        ),
        "one 1|one 1|s=one 1"
    );
    assert_eq!(
        run(
            html,
            &format!("s.value = '2'; return [s.value, s.selectedIndex, {sent}].join('|')")
        ),
        "2|1|s=2"
    );
}
