//! What pages tell the servers they call about their own address: `referrerpolicy` attributes,
//! `noreferrer` links, `fetch` options, redirects and `document.referrer`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lumen_engine::{NavigatorSession, RenderOptions};
use lumen_error::ScopedThreadLogDir;
use lumen_script::ScriptValue;

/// What a server answers to a path: extra header lines (each ending in CRLF) and the body. A
/// `Location` among the headers makes it a redirect.
type Routes = Box<dyn Fn(&str) -> (String, String) + Send>;

/// The path and the head lines of each request.
type Log = Mutex<Vec<(String, Vec<String>)>>;

/// A local server that answers any number of requests and remembers their heads.
struct Server {
    origin: String,
    seen: Arc<Log>,
}

impl Server {
    fn start(routes: Routes) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        std::thread::spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                answer(stream, &routes, &log);
            }
        });
        Self { origin, seen }
    }

    /// The header `name` of the only request for `path`.
    fn header(&self, path: &str, name: &str) -> Option<String> {
        let seen = self.seen.lock().unwrap();
        let requests: Vec<_> = seen.iter().filter(|(p, _)| p == path).collect();
        assert_eq!(requests.len(), 1, "requests for {path} in {seen:?}");
        requests[0].1.iter().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name)
                .then(|| value.trim().to_owned())
        })
    }

    fn referer(&self, path: &str) -> Option<String> {
        self.header(path, "referer")
    }
}

fn answer(mut stream: TcpStream, routes: &Routes, log: &Log) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut head = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        if line == "\r\n" {
            break;
        }
        head.push(line.trim_end().to_owned());
    }
    let length = head
        .iter()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")?
                .trim()
                .parse()
                .ok()
        })
        .unwrap_or(0);
    let _ = reader.read_exact(&mut vec![0; length]);
    let path = head[0].split(' ').nth(1).unwrap_or_default().to_owned();
    log.lock().unwrap().push((path.clone(), head));
    let (headers, body) = routes(&path);
    let status = if headers.contains("Location:") {
        "302 Found"
    } else {
        "200 OK"
    };
    let kind = match path.rsplit('.').next() {
        Some("css") => "text/css",
        Some("js") => "text/javascript",
        Some("svg") => "image/svg+xml",
        _ => "text/html",
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nAccess-Control-Allow-Origin: *\r\n\
         {headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

const SVG: &str = r#"<svg width="2" height="2"><rect width="2" height="2"/></svg>"#;

/// A server whose pages say `document.referrer` and whose other files are empty.
fn other_site() -> Server {
    Server::start(Box::new(|path| {
        let body = if path.ends_with(".svg") { SVG } else { "" };
        (String::new(), body.to_owned())
    }))
}

fn text(session: &mut NavigatorSession, expression: &str) -> String {
    match session.eval_script(expression).unwrap() {
        ScriptValue::String(value) => value.to_string(),
        other => panic!("{expression} gave {other:?}"),
    }
}

fn open(url: &str) -> NavigatorSession {
    let mut session = NavigatorSession::new(RenderOptions::default());
    session.load_url(url).unwrap();
    session.settle_timers(200, 16).unwrap();
    session
}

#[test]
fn elements_choose_the_policy_of_what_they_load() {
    let _logs = ScopedThreadLogDir::new_temp("referrer_elements");
    let site = Server::start(Box::new(|path| {
        let body = match path {
            "/page?q=1" => {
                r#"<link rel="preload" href="/a.css" referrerpolicy="unsafe-url">
                <link rel="stylesheet" href="/a.css" referrerpolicy="no-referrer">
                <link rel="stylesheet" href="/b.css" referrerpolicy="bogus">
                <script src="/a.js" referrerpolicy="ORIGIN"></script>
                <script type="module" src="/m.js" referrerpolicy="no-referrer"></script>
                <img src="/a.svg" referrerpolicy="origin"><img src="/b.svg">
                <script>
                var add = function (tag, values) {
                    var made = document.createElement(tag);
                    Object.assign(made, values);
                    document.body.appendChild(made);
                };
                add('img', { src: '/late.svg', referrerPolicy: 'no-referrer' });
                add('script', { src: '/late.js', referrerPolicy: 'no-referrer' });
                add('script', { src: '/plain.js' });
                add('link', { rel: 'stylesheet', href: '/late.css', referrerPolicy: 'origin' });
                </script>"#
            }
            "/m.js" => "import './part.js';",
            path if path.ends_with(".svg") => SVG,
            _ => "",
        };
        (String::new(), body.to_owned())
    }));
    let page = format!("{}/page?q=1", site.origin);
    let origin = format!("{}/", site.origin);
    open(&page);
    for (path, expected) in [
        ("/a.css", None),
        ("/b.css", Some(&page)),
        ("/a.js", Some(&origin)),
        ("/m.js", None),
        ("/part.js", None),
        ("/a.svg", Some(&origin)),
        ("/b.svg", Some(&page)),
        ("/late.svg", None),
        ("/late.js", None),
        ("/plain.js", Some(&page)),
        ("/late.css", Some(&origin)),
    ] {
        assert_eq!(site.referer(path).as_ref(), expected, "{path}");
    }
}

#[test]
fn fetch_and_request_options_choose_the_referrer() {
    let _logs = ScopedThreadLogDir::new_temp("referrer_fetch");
    let other = other_site();
    let target = other.origin.clone();
    let site = Server::start(Box::new(move |path| {
        let body = match path {
            "/page" => format!(
                r#"<script>
                fetch('/none', {{ referrerPolicy: 'no-referrer' }});
                fetch('/empty', {{ referrer: '' }});
                fetch('/given', {{ referrer: '/some/where#part' }});
                fetch('/foreign', {{ referrer: 'https://forged.test/' }});
                fetch('{target}/unsafe', {{ referrerPolicy: 'unsafe-url' }});
                fetch('{target}/plain');
                var request = new Request('/request', {{ referrer: '/r', referrerPolicy: 'unsafe-url' }});
                fetch(request);
                fetch(new Request('/copy', request.clone()));
                fetch(new Request('/x'), {{ method: 'GET' }});
                var errors = [];
                ['bogus', 'ORIGIN'].forEach(function (policy) {{
                    try {{ new Request('/', {{ referrerPolicy: policy }}); }}
                    catch (error) {{ errors.push(error.name); }}
                }});
                try {{ new Request('/', {{ referrer: 'http://[' }}); }}
                catch (error) {{ errors.push(error.name); }}
                var told = [request.referrer, request.referrerPolicy, new Request(request).referrerPolicy,
                    new Request(request, {{ method: 'POST' }}).referrer,
                    new Request('/', {{ referrer: 'https://forged.test/' }}).referrer].join('|');
                </script>"#
            ),
            _ => String::new(),
        };
        (String::new(), body)
    }));
    let page = format!("{}/page", site.origin);
    let mut session = open(&page);
    let at = |path: &str| format!("{}{path}", site.origin);
    assert_eq!(site.referer("/none"), None);
    assert_eq!(site.referer("/empty"), None);
    assert_eq!(site.referer("/given"), Some(at("/some/where")));
    assert_eq!(site.referer("/foreign"), Some(at("/page")));
    assert_eq!(site.referer("/request"), Some(at("/r")));
    assert_eq!(site.referer("/x"), Some(at("/page")));
    assert_eq!(other.referer("/unsafe"), Some(at("/page")));
    assert_eq!(other.referer("/plain"), Some(at("/")));
    assert_eq!(
        text(&mut session, "errors.join()"),
        "TypeError,TypeError,TypeError"
    );
    assert_eq!(
        text(&mut session, "told"),
        format!(
            "{}|unsafe-url|unsafe-url|about:client|about:client",
            at("/r")
        )
    );
}

#[test]
fn redirects_apply_the_policy_again_and_may_change_it() {
    let _logs = ScopedThreadLogDir::new_temp("referrer_redirects");
    let other = other_site();
    let target = other.origin.clone();
    let site = Server::start(Box::new(move |path| {
        let to =
            |path: &str, more: &str| (format!("Location: {target}{path}\r\n{more}"), String::new());
        match path {
            "/same" => to("/same", ""),
            "/default" => to("/default", ""),
            "/changed" => to("/changed", "Referrer-Policy: no-referrer\r\n"),
            "/opened" => to("/opened", "Referrer-Policy: bogus, unsafe-url\r\n"),
            _ => (
                String::new(),
                "<script>fetch('/same', { referrerPolicy: 'same-origin' });\
                 ['/default', '/changed', '/opened'].forEach(function (path) { fetch(path); });\
                 </script>"
                    .to_owned(),
            ),
        }
    }));
    let page = format!("{}/page", site.origin);
    open(&page);
    for path in ["/same", "/default", "/changed", "/opened"] {
        assert_eq!(site.referer(path).as_ref(), Some(&page), "{path}");
    }
    assert_eq!(other.referer("/same"), None);
    assert_eq!(other.referer("/default"), Some(format!("{}/", site.origin)));
    assert_eq!(other.referer("/changed"), None);
    assert_eq!(other.referer("/opened"), Some(page));
}

/// Follows the link `link` of a page served with `headers` to another site, by way of a
/// redirect of that site. Returns the origin of the first page, the `Referer` the last page was
/// asked for with, its `Sec-Fetch-Site`, and `document.referrer` there.
fn follow(headers: &'static str, link: &'static str) -> (String, Option<String>, String, String) {
    let other = Server::start(Box::new(|path| match path {
        "/start" => ("Location: /end\r\n".to_owned(), String::new()),
        _ => (
            String::new(),
            "<script>var early = document.referrer</script>".to_owned(),
        ),
    }));
    let target = other.origin.clone();
    let site = Server::start(Box::new(move |_| {
        let link = link.replace("TARGET", &format!("{target}/start"));
        (
            headers.to_owned(),
            format!("<style>body{{margin:0}}a{{display:block;height:50px}}</style>{link}"),
        )
    }));
    let mut session = open(&format!("{}/page?q=1", site.origin));
    assert_eq!(text(&mut session, "document.referrer"), "");
    assert!(session.handle_click(5.0, 5.0).unwrap());
    assert_eq!(
        text(&mut session, "early"),
        text(&mut session, "document.referrer")
    );
    let said = text(&mut session, "document.referrer");
    // Going back and forward keeps what each page was told.
    assert!(session.back().unwrap());
    assert_eq!(text(&mut session, "document.referrer"), "");
    assert!(session.forward().unwrap());
    assert_eq!(text(&mut session, "document.referrer"), said);
    (
        site.origin.clone(),
        other.referer("/end"),
        other.header("/end", "sec-fetch-site").unwrap_or_default(),
        said,
    )
}

#[test]
fn links_tell_the_next_page_what_the_policy_allows() {
    let _logs = ScopedThreadLogDir::new_temp("referrer_links");
    let (origin, sent, site, said) = follow("", "<a href='TARGET'>go</a>");
    assert_eq!(sent, Some(format!("{origin}/")));
    assert_eq!(said, format!("{origin}/"));
    assert_eq!(site, "same-site");

    let (origin, sent, _, said) = follow("", "<a href='TARGET' referrerpolicy='unsafe-url'>go</a>");
    assert_eq!(sent, Some(format!("{origin}/page?q=1")));
    assert_eq!(said, format!("{origin}/page?q=1"));

    for (headers, link) in [
        (
            "",
            "<a href='TARGET' rel='external NoReferrer' referrerpolicy='unsafe-url'>go</a>",
        ),
        ("", "<a href='TARGET' referrerpolicy='same-origin'>go</a>"),
        (
            "Referrer-Policy: no-referrer\r\n",
            "<a href='TARGET'>go</a>",
        ),
    ] {
        let (_, sent, _, said) = follow(headers, link);
        assert_eq!(sent, None, "{link}");
        assert_eq!(said, "", "{link}");
    }
}

#[test]
fn forms_send_their_page_and_hide_it_when_asked() {
    let _logs = ScopedThreadLogDir::new_temp("referrer_forms");
    let site = Server::start(Box::new(|path| {
        let rel = if path == "/quiet" { "noreferrer" } else { "" };
        (
            String::new(),
            format!(
                "<style>body{{margin:0}}button{{display:block;width:100px;height:50px}}</style>\
                 <form method=post action='{path}/sent' rel='{rel}'><button>go</button></form>"
            ),
        )
    }));
    for (path, referrer, origin) in [
        (
            "/open",
            format!("{}/open", site.origin),
            site.origin.as_str(),
        ),
        ("/quiet", String::new(), "null"),
    ] {
        let mut session = open(&format!("{}{path}", site.origin));
        assert!(session.handle_click(5.0, 5.0).unwrap());
        let sent = format!("{path}/sent");
        assert_eq!(site.referer(&sent).unwrap_or_default(), referrer);
        assert_eq!(site.header(&sent, "origin").as_deref(), Some(origin));
        assert_eq!(text(&mut session, "document.referrer"), referrer);
    }
}

#[test]
fn links_from_other_sites_keep_lax_cookies() {
    let _logs = ScopedThreadLogDir::new_temp("referrer_cookies");
    let shop = Server::start(Box::new(|_| {
        (
            "Set-Cookie: lax=1; SameSite=Lax\r\nSet-Cookie: strict=1; SameSite=Strict\r\n"
                .to_owned(),
            String::new(),
        )
    }));
    // The same server under another name is another site.
    let shop_address = shop.origin.clone();
    let site = Server::start(Box::new(move |_| {
        (
            String::new(),
            format!(
                "<style>body{{margin:0}}a{{display:block;height:50px}}</style>\
                 <a href='{shop_address}/again'>go</a>"
            ),
        )
    }));
    let mut session = NavigatorSession::new(RenderOptions::default());
    session.load_url(&format!("{}/", shop.origin)).unwrap();
    session
        .load_url(&site.origin.replace("127.0.0.1", "localhost"))
        .unwrap();
    assert!(session.handle_click(5.0, 5.0).unwrap());
    assert_eq!(shop.header("/again", "cookie").as_deref(), Some("lax=1"));
    assert_eq!(
        shop.header("/again", "sec-fetch-site").as_deref(),
        Some("cross-site")
    );
    assert_eq!(
        shop.header("/again", "sec-fetch-user").as_deref(),
        Some("?1")
    );
}

#[test]
fn stylesheet_fonts_and_images_use_the_stylesheet_as_referrer() {
    let _logs = ScopedThreadLogDir::new_temp("referrer_stylesheet");
    let site = Server::start(Box::new(|path| {
        let body = match path {
            "/page" => {
                r#"<link rel="stylesheet" href="/css/theme.css">
                <style>.inline { background-image: url(/img/inline.svg); }</style>
                <div class="box"></div>
                <div class="inline"></div>
                <div id="late"></div>
                <script>
                document.getElementById('late').className = 'late-bg';
                </script>"#
            }
            "/css/theme.css" => {
                r#"@font-face { font-family: TestFont; src: url(../fonts/test.woff2); }
                body { font-family: TestFont; }
                .box { background-image: url(../img/sheet.svg); }
                .late-bg { background-image: url(../img/late-sheet.svg); }"#
            }
            path if path.ends_with(".svg") => SVG,
            _ => "",
        };
        (String::new(), body.to_owned())
    }));
    let page = format!("{}/page", site.origin);
    let sheet = format!("{}/css/theme.css", site.origin);
    let _session = open(&page);

    assert_eq!(
        site.referer("/fonts/test.woff2").as_deref(),
        Some(sheet.as_str())
    );
    assert_eq!(
        site.referer("/img/sheet.svg").as_deref(),
        Some(sheet.as_str())
    );
    assert_eq!(
        site.referer("/img/late-sheet.svg").as_deref(),
        Some(sheet.as_str())
    );
    assert_eq!(
        site.referer("/img/inline.svg").as_deref(),
        Some(page.as_str())
    );
}

#[test]
fn push_state_updates_referrer_for_fetches_images_and_navigation() {
    let _logs = ScopedThreadLogDir::new_temp("referrer_push_state");
    let site = Server::start(Box::new(|path| {
        let body = match path {
            "/start" => {
                r#"<style>body{margin:0}a{display:block;height:50px}</style>
                <a href="/dest">go</a>
                <script>
                history.pushState({ step: 1 }, '', '/pushed/view');
                fetch('/api/from-fetch');
                var xhr = new XMLHttpRequest();
                xhr.open('GET', '/api/from-xhr', false);
                xhr.send();
                var img = document.createElement('img');
                img.src = '/after-push.svg';
                document.body.appendChild(img);
                </script>"#
            }
            path if path.ends_with(".svg") => SVG,
            _ => "",
        };
        (String::new(), body.to_owned())
    }));
    let start = format!("{}/start", site.origin);
    let pushed = format!("{}/pushed/view", site.origin);
    let mut session = open(&start);
    assert!(session.handle_click(5.0, 5.0).unwrap());

    assert_eq!(
        site.referer("/api/from-fetch").as_deref(),
        Some(pushed.as_str())
    );
    assert_eq!(
        site.referer("/api/from-xhr").as_deref(),
        Some(pushed.as_str())
    );
    assert_eq!(
        site.referer("/after-push.svg").as_deref(),
        Some(pushed.as_str())
    );
    assert_eq!(site.referer("/dest").as_deref(), Some(pushed.as_str()));
}

#[test]
fn fetch_no_cors_resolves_with_opaque_response_cross_origin() {
    let _logs = ScopedThreadLogDir::new_temp("fetch_no_cors_opaque");
    let other = Server::start(Box::new(|_| {
        // Deliberately no Access-Control-Allow-Origin header.
        (String::new(), "secret-body".to_owned())
    }));
    let target = format!("{}/ping", other.origin);
    let site = Server::start(Box::new(move |_| {
        (
            String::new(),
            format!(
                r#"<script>
                var out = 'pending';
                fetch('{target}', {{ mode: 'no-cors' }}).then(function (r) {{
                    return r.text().then(function (t) {{
                        out = [r.type, r.status, r.ok, t.length].join(',');
                    }});
                }}).catch(function (e) {{ out = 'ERR:' + e; }});
                </script>"#
            ),
        )
    }));
    let mut session = open(&format!("{}/page", site.origin));
    assert_eq!(text(&mut session, "out"), "opaque,0,false,0");
}
