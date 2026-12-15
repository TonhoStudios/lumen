use super::*;

fn href(input: &str) -> String {
    Url::parse(input, None).map_or_else(|error| format!("!{error}"), |url| url.href())
}

fn join(base: &str, input: &str) -> String {
    let base = Url::parse(base, None).unwrap();
    Url::parse(input, Some(&base)).map_or_else(|error| format!("!{error}"), |url| url.href())
}

#[test]
fn absolute_urls_are_normalized() {
    for (input, expected) in [
        ("HTTP://EXAMPLE.com:80", "http://example.com/"),
        (" https:\\\\a.com\\b\\..\\c ", "https://a.com/c"),
        (
            "https://a.com/a b?q='x y'#é",
            "https://a.com/a%20b?q=%27x%20y%27#%C3%A9",
        ),
        ("https://a.com/São?ã", "https://a.com/S%C3%A3o?%C3%A3"),
        ("https://a.com/%7Efoo/%2e%2E/x", "https://a.com/x"),
        ("ht\ntps://a.com/\tx", "https://a.com/x"),
        ("https://u:p@a.com:8080/", "https://u:p@a.com:8080/"),
        ("about:blank", "about:blank"),
        ("mailto:a@b.c", "mailto:a@b.c"),
        ("data:text/html,<b>1</b>#x", "data:text/html,<b>1</b>#x"),
        ("chrome-extension://abc/d", "chrome-extension://abc/d"),
        ("file:///C:/a/../../../b", "file:///C:/b"),
        ("file:///C|/a", "file:///C:/a"),
    ] {
        assert_eq!(href(input), expected, "{input}");
    }
}

#[test]
fn hosts_are_converted_and_checked() {
    for (input, expected) in [
        ("https://тест/", "https://xn--e1aybc/"),
        ("https://Bücher.example/", "https://xn--bcher-kva.example/"),
        ("https://日本語。jp", "https://xn--wgv71a119e.jp/"),
        ("https://ＧＯ.com", "https://go.com/"),
        ("https://0x7f.1/", "https://127.0.0.1/"),
        ("http://[::0001]/", "http://[::1]/"),
    ] {
        assert_eq!(href(input), expected, "{input}");
    }
    for bad in [
        "https://",
        "https://a b/",
        "https://a.com:99999/",
        "https://a.com:x/",
        "https://1.2.3.256/",
        "https://1.2.3.4.5/",
        "http://[::g]/",
        "https://a%00b/",
        "https://a%ffb/",
        "no scheme",
        "",
    ] {
        assert!(href(bad).starts_with('!'), "{bad}: {}", href(bad));
    }
    let long = "é".repeat(5000);
    assert!(href(&format!("https://{long}.com/")).starts_with('!'));
}

#[test]
fn references_are_resolved() {
    let base = "https://a.com/x/y?q#f";
    for (input, expected) in [
        ("", "https://a.com/x/y?q"),
        ("z", "https://a.com/x/z"),
        ("../../z/.", "https://a.com/z/"),
        ("?n", "https://a.com/x/y?n"),
        ("#n", "https://a.com/x/y?q#n"),
        ("/r", "https://a.com/r"),
        ("//b.com/r", "https://b.com/r"),
        ("https:rel", "https://a.com/x/rel"),
        ("http:rel", "http://rel/"),
        ("data:,x", "data:,x"),
    ] {
        assert_eq!(join(base, input), expected, "{input}");
    }
    assert_eq!(join("file:///C:/a/b", "/d"), "file:///C:/d");
}

#[test]
fn urls_without_a_hierarchy_only_take_fragments() {
    assert_eq!(join("about:blank", "#x"), "about:blank#x");
    assert!(join("about:blank", "x").starts_with('!'));
    assert!(join("data:,a", "?x").starts_with('!'));
}

#[test]
fn origins_are_only_shared_by_network_urls() {
    let origin = |text: &str| Url::parse(text, None).unwrap().origin();
    assert_eq!(origin("https://a.com:443/x"), "https://a.com");
    assert_eq!(origin("wss://a.com:1/x"), "wss://a.com:1");
    assert_eq!(origin("blob:https://a.com/uuid"), "https://a.com");
    assert_eq!(origin("file:///a"), "null");
    assert_eq!(origin("data:,"), "null");
    assert_eq!(origin("blob:file:///a"), "null");
}

#[test]
fn setters_keep_the_url_valid() {
    let mut url = Url::parse("https://a.com/x?q#f", None).unwrap();
    url.set_host("b.com:81");
    url.set_path("c%20d e");
    url.set_search("a='1'");
    url.set_hash("");
    assert_eq!(url.href(), "https://b.com:81/c%20d%20e?a=%271%27");
    url.set_host("");
    url.set_host("bad host");
    url.set_port("nope");
    url.set_scheme("mailto");
    url.set_hostname("c.com:5");
    assert_eq!(url.host_and_port(), "b.com:81");
    url.set_port("443");
    url.set_scheme("http:");
    url.set_username("u@");
    assert_eq!(url.href(), "http://u%40@b.com/c%20d%20e?a=%271%27");

    let mut opaque = Url::parse("mailto:a@b.c", None).unwrap();
    opaque.set_path("/x");
    opaque.set_host("h");
    opaque.set_username("u");
    assert_eq!(opaque.href(), "mailto:a@b.c");
}
