#![forbid(unsafe_code)]

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use lumen_compress::deflate::compress_raw_deflate_fixed;
use lumen_error::{ErrorTier, ScopedThreadLogDir, Subsystem};
use lumen_limits::ResourceLimits;
use lumen_net::{
    connect_tls, decode_brotli_bounded, decode_gzip_bounded, parse_http_response_bytes,
    parse_http_response_stream, CancellationToken, HttpClient, ParsedUrl, UrlScheme,
};

fn ieee_crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    const MOD_ADLER: u32 = 65_521;
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for chunk in data.chunks(5552) {
        for &b in chunk {
            s1 += u32::from(b);
            s2 += s1;
        }
        s1 %= MOD_ADLER;
        s2 %= MOD_ADLER;
    }
    (s2 << 16) | s1
}

fn encode_test_gzip(raw: &[u8], with_optional_fields: bool) -> Vec<u8> {
    let deflate = compress_raw_deflate_fixed(raw);
    let mut out = Vec::with_capacity(deflate.len() + 64);

    let flags = if with_optional_fields {
        0x02 | 0x04 | 0x08 | 0x10 // FHCRC | FEXTRA | FNAME | FCOMMENT
    } else {
        0x00
    };

    out.extend_from_slice(&[0x1F, 0x8B, 8, flags]);
    out.extend_from_slice(&0u32.to_le_bytes()); // MTIME
    out.push(0); // XFL
    out.push(255); // OS

    if with_optional_fields {
        // FEXTRA: 4 bytes
        out.extend_from_slice(&4u16.to_le_bytes());
        out.extend_from_slice(b"LMEN");
        // FNAME
        out.extend_from_slice(b"payload.txt\0");
        // FCOMMENT
        out.extend_from_slice(b"lumen-net test\0");
        // FHCRC
        let hcrc = (ieee_crc32(&out) & 0xFFFF) as u16;
        out.extend_from_slice(&hcrc.to_le_bytes());
    }

    out.extend_from_slice(&deflate);
    out.extend_from_slice(&ieee_crc32(raw).to_le_bytes());
    out.extend_from_slice(&((raw.len() & 0xFFFF_FFFF) as u32).to_le_bytes());
    out
}

fn encode_test_zlib(raw: &[u8]) -> Vec<u8> {
    let deflate = compress_raw_deflate_fixed(raw);
    let mut out = Vec::with_capacity(deflate.len() + 6);
    out.extend_from_slice(&[0x78, 0x9C]);
    out.extend_from_slice(&deflate);
    out.extend_from_slice(&adler32(raw).to_be_bytes());
    out
}

fn spawn_single_response_server(raw_response: Vec<u8>) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral localhost");
    let addr = listener.local_addr().expect("local_addr");
    let handle = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut req_buf = [0u8; 2048];
            let _ = stream.read(&mut req_buf);
            let _ = stream.write_all(&raw_response);
            let _ = stream.flush();
        }
    });
    (format!("http://{addr}"), handle)
}

#[test]
fn url_parsing_resolution_limits_credentials_and_scheme_policy() {
    let _log_scope = ScopedThreadLogDir::new_temp("net_url_policy");
    let limits = ResourceLimits::strict_for_tests();

    // HTTP & HTTPS & normalization
    let http = ParsedUrl::parse("HTTP://Example.COM:8080/a/./b/../c?x=1#frag", &limits)
        .expect("valid http url");
    assert_eq!(http.scheme(), UrlScheme::Http);
    assert_eq!(http.host(), "example.com");
    assert_eq!(http.port(), Some(8080));
    assert_eq!(http.effective_port(), Some(8080));
    assert_eq!(http.path(), "/a/c");
    assert_eq!(http.query(), Some("x=1"));
    assert_eq!(http.path_and_query(), "/a/c?x=1");
    assert_eq!(http.as_str(), "http://example.com:8080/a/c?x=1");
    assert_eq!(http.to_file_path(), None);

    let https = ParsedUrl::parse("https://example.com", &limits).expect("valid https url");
    assert_eq!(https.scheme(), UrlScheme::Https);
    assert_eq!(https.port(), None);
    assert_eq!(https.effective_port(), Some(443));
    assert_eq!(https.path(), "/");
    assert_eq!(https.path_and_query(), "/");
    assert_eq!(https.as_str(), "https://example.com/");

    // IPv6 literal
    let ipv6 =
        ParsedUrl::parse("http://[::1]:9000/api/v1?ok=1#sec", &limits).expect("valid ipv6 url");
    assert_eq!(ipv6.host(), "[::1]");
    assert_eq!(ipv6.port(), Some(9000));
    assert_eq!(ipv6.effective_port(), Some(9000));
    assert_eq!(ipv6.as_str(), "http://[::1]:9000/api/v1?ok=1");

    // file:// URLs (Windows & Linux style)
    let win_file = ParsedUrl::parse("file:///C:/Users/Alice/dir/../page.html#top", &limits)
        .expect("valid windows file url");
    assert_eq!(win_file.scheme(), UrlScheme::File);
    assert_eq!(win_file.effective_port(), None);
    assert_eq!(win_file.path(), "/C:/Users/Alice/page.html");
    #[cfg(windows)]
    {
        assert_eq!(
            win_file
                .to_file_path()
                .expect("windows path")
                .to_string_lossy(),
            r"C:\Users\Alice\page.html"
        );
    }

    let linux_file =
        ParsedUrl::parse("file:///tmp/demo/../index.html#frag", &limits).expect("linux file url");
    assert_eq!(linux_file.path(), "/tmp/index.html");
    #[cfg(not(windows))]
    {
        assert_eq!(
            linux_file
                .to_file_path()
                .expect("linux path")
                .to_string_lossy(),
            "/tmp/index.html"
        );
    }

    // Relative resolution variants
    let base = ParsedUrl::parse("https://example.com/docs/v1/guide.html?old=1", &limits)
        .expect("base url");
    assert_eq!(
        base.resolve("#section", &limits).unwrap().as_str(),
        "https://example.com/docs/v1/guide.html?old=1"
    );
    assert_eq!(
        base.resolve("?new=2#sec", &limits).unwrap().as_str(),
        "https://example.com/docs/v1/guide.html?new=2"
    );
    assert_eq!(
        base.resolve("/root/app.css?v=3", &limits).unwrap().as_str(),
        "https://example.com/root/app.css?v=3"
    );
    assert_eq!(
        base.resolve("//cdn.example.net/lib.js#h", &limits)
            .unwrap()
            .as_str(),
        "https://cdn.example.net/lib.js"
    );
    assert_eq!(
        base.resolve("../img/logo.png?s=1", &limits)
            .unwrap()
            .as_str(),
        "https://example.com/docs/img/logo.png?s=1"
    );
    assert_eq!(
        base.resolve("http://other.example/ok", &limits)
            .unwrap()
            .as_str(),
        "http://other.example/ok"
    );

    // max_url_bytes enforcement on parse and resolve
    let too_long = format!("https://example.com/{}", "a".repeat(limits.max_url_bytes));
    let err_len = ParsedUrl::parse(&too_long, &limits).expect_err("oversized url must fail");
    assert_eq!(err_len.tier, ErrorTier::Medium);
    assert_eq!(err_len.subsystem, Subsystem::Net);
    assert_eq!(err_len.code, "URL_BYTES");

    let ref_too_long = format!("/{}", "b".repeat(limits.max_url_bytes));
    let err_res_len = base
        .resolve(&ref_too_long, &limits)
        .expect_err("oversized resolve ref must fail");
    assert_eq!(err_res_len.tier, ErrorTier::Medium);
    assert_eq!(err_res_len.code, "URL_BYTES");

    // Whitespace / control characters, cleaned as the URL Standard does: trimmed at the ends,
    // tabs and newlines dropped, other spaces percent-encoded; a space in the host stays invalid.
    let spaced = ParsedUrl::parse("  https://example.com/a b\n/c\t?q=1 2 ", &limits)
        .expect("whitespace is cleaned");
    assert_eq!(spaced.as_str(), "https://example.com/a%20b/c?q=1%202");
    let relative = base
        .resolve("\n   ../img/new logo.png  ", &limits)
        .expect("whitespace in a reference is cleaned");
    assert!(relative.as_str().ends_with("/img/new%20logo.png"));
    let err_ws = ParsedUrl::parse("https://exa mple.com/", &limits).expect_err("space in host");
    assert_eq!(err_ws.tier, ErrorTier::Medium);
    assert_eq!(err_ws.code, "INVALID_URL");

    // Empty path segments are kept; dot segments are resolved.
    let slashes = ParsedUrl::parse("https://cdn.example/a//b/./c/../d/", &limits).expect("slashes");
    assert_eq!(slashes.path(), "/a//b/d/");
    let dot_end = ParsedUrl::parse("https://cdn.example/a/b/..", &limits).expect("dot end");
    assert_eq!(dot_end.path(), "/a/");

    // Unsupported schemes
    for bad in [
        "javascript:alert(1)",
        "data:text/html,<h1>x</h1>",
        "ftp://example.com/pub",
    ] {
        let err = ParsedUrl::parse(bad, &limits).expect_err("unsupported scheme must fail");
        assert_eq!(err.tier, ErrorTier::Medium);
        assert_eq!(err.subsystem, Subsystem::Net);
        assert_eq!(err.code, "UNSUPPORTED_URL_SCHEME");
    }

    // Embedded credentials rejected at ErrorTier::High
    for cred_url in [
        "http://alice@example.com/home",
        "https://alice:hunter2@example.com/login",
        "file://user:pass@localhost/etc/passwd",
    ] {
        let err = ParsedUrl::parse(cred_url, &limits).expect_err("credentials must fail");
        assert_eq!(err.tier, ErrorTier::High);
        assert_eq!(err.subsystem, Subsystem::Net);
        assert_eq!(err.code, "URL_CREDENTIALS_REJECTED");
    }

    // http(s):// -> file:// blocked at ErrorTier::High via resolve, validate_subresource_access, validate_redirect_target
    let err_escalate = base
        .resolve("file:///etc/passwd", &limits)
        .expect_err("https -> file resolution must fail");
    assert_eq!(err_escalate.tier, ErrorTier::High);
    assert_eq!(err_escalate.subsystem, Subsystem::Net);
    assert_eq!(err_escalate.code, "ORIGIN_SCHEME_VIOLATION");

    let err_sub = http
        .validate_subresource_access(&linux_file)
        .expect_err("http -> file subresource must fail");
    assert_eq!(err_sub.tier, ErrorTier::High);
    assert_eq!(err_sub.code, "ORIGIN_SCHEME_VIOLATION");

    let err_redir = https
        .validate_redirect_target(&win_file)
        .expect_err("https -> file redirect must fail");
    assert_eq!(err_redir.tier, ErrorTier::High);
    assert_eq!(err_redir.code, "ORIGIN_SCHEME_VIOLATION");

    // HttpClient rejects file://
    let client = HttpClient::new(limits);
    let err_file_client = client
        .get("file:///etc/passwd")
        .expect_err("HttpClient must reject file://");
    assert_eq!(err_file_client.tier, ErrorTier::Medium);
    assert_eq!(err_file_client.code, "FILE_URL_REQUIRES_LOCAL_READER");
}

#[test]
fn http_200_content_length_chunked_deflate_and_gzip() {
    let _log_scope = ScopedThreadLogDir::new_temp("net_http_200");
    let limits = ResourceLimits::strict_for_tests();
    let client = HttpClient::new(limits);

    // 1. Content-Length over localhost
    let body1 = b"Hello Lumen HTTP/1.1!";
    let raw1 = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n\r\n",
        body1.len()
    )
    .into_bytes();
    let mut full1 = raw1;
    full1.extend_from_slice(body1);
    let (base1, h1) = spawn_single_response_server(full1);
    let resp1 = client
        .get(&format!("{base1}/hello"))
        .expect("200 Content-Length");
    h1.join().expect("server thread join");
    assert_eq!(resp1.status, 200);
    assert_eq!(resp1.content_type(), Some("text/plain; charset=utf-8"));
    assert_eq!(
        resp1.header("CONTENT-TYPE"),
        Some("text/plain; charset=utf-8")
    );
    assert_eq!(resp1.body, body1);

    // 2. Transfer-Encoding: chunked with extensions & trailers over localhost
    let chunked_raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: text/html\r\n\r\n5;ext=1\r\nHello\r\n7\r\n Chunk!\r\n0\r\nX-Trailer: done\r\n\r\n".to_vec();
    let (base2, h2) = spawn_single_response_server(chunked_raw);
    let resp2 = client
        .get(&format!("{base2}/chunked"))
        .expect("200 chunked");
    h2.join().expect("server thread join");
    assert_eq!(resp2.status, 200);
    assert_eq!(resp2.body, b"Hello Chunk!");

    // 3. Content-Encoding: deflate (zlib-wrapped + raw fallback)
    let plain = b"Lumen deflate payload repeated repeated repeated!";
    let zlib_bytes = encode_test_zlib(plain);
    let mut raw3 = format!(
        "HTTP/1.1 200 OK\r\nContent-Encoding: deflate\r\nContent-Length: {}\r\n\r\n",
        zlib_bytes.len()
    )
    .into_bytes();
    raw3.extend_from_slice(&zlib_bytes);
    let (base3, h3) = spawn_single_response_server(raw3);
    let resp3 = client
        .get(&format!("{base3}/zlib"))
        .expect("200 zlib deflate");
    h3.join().expect("server thread join");
    assert_eq!(resp3.body, plain);

    let raw_deflate = compress_raw_deflate_fixed(plain);
    let mut raw3b = format!(
        "HTTP/1.1 200 OK\r\nContent-Encoding: deflate\r\nContent-Length: {}\r\n\r\n",
        raw_deflate.len()
    )
    .into_bytes();
    raw3b.extend_from_slice(&raw_deflate);
    let url3b = ParsedUrl::parse("http://127.0.0.1/raw_deflate", &limits).unwrap();
    let resp3b = parse_http_response_bytes(&raw3b, url3b, &limits).expect("raw deflate fallback");
    assert_eq!(resp3b.body, plain);

    // 4. Content-Encoding: gzip (with optional FEXTRA, FNAME, FCOMMENT, FHCRC)
    let gzip_bytes = encode_test_gzip(plain, true);
    let mut raw4 = format!(
        "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
        gzip_bytes.len()
    )
    .into_bytes();
    raw4.extend_from_slice(&gzip_bytes);
    let (base4, h4) = spawn_single_response_server(raw4);
    let resp4 = client.get(&format!("{base4}/gzip")).expect("200 gzip");
    h4.join().expect("server thread join");
    assert_eq!(resp4.body, plain);

    // 4b. Content-Encoding: br (RFC 7932), as produced by the reference encoder
    let brotli_plain = b"<p>hello brotli hello brotli hello</p>";
    let brotli_bytes: [u8; 38] = [
        27, 37, 0, 248, 157, 9, 54, 78, 168, 119, 55, 188, 230, 17, 67, 131, 147, 32, 108, 116,
        233, 83, 38, 151, 108, 105, 111, 37, 200, 82, 213, 192, 51, 133, 85, 230, 47, 36,
    ];
    let mut raw_br = format!(
        "HTTP/1.1 200 OK\r\nContent-Encoding: br\r\nContent-Length: {}\r\n\r\n",
        brotli_bytes.len()
    )
    .into_bytes();
    raw_br.extend_from_slice(&brotli_bytes);
    let url_br = ParsedUrl::parse("http://127.0.0.1/brotli", &limits).unwrap();
    let resp_br = parse_http_response_bytes(&raw_br, url_br, &limits).expect("brotli body");
    assert_eq!(resp_br.body, brotli_plain);
    let err_br = decode_brotli_bounded(&brotli_bytes, 8).expect_err("over-limit brotli must fail");
    assert_eq!(err_br.code, "HTTP_BODY_BYTES");
    let err_br = decode_brotli_bounded(&brotli_bytes[..10], 1024).expect_err("truncated brotli");
    assert_eq!(err_br.code, "BROTLI_ERROR");

    // An empty body that claims an encoding is empty, as in browsers; a truncated one fails.
    let empty_raw =
        b"HTTP/1.1 404 Not Found\r\nContent-Encoding: gzip\r\nContent-Length: 0\r\n\r\n";
    let url_empty = ParsedUrl::parse("http://127.0.0.1/empty", &limits).unwrap();
    let resp_empty = parse_http_response_bytes(empty_raw, url_empty, &limits).expect("empty gzip");
    assert!(resp_empty.body.is_empty());
    let err_short = decode_gzip_bounded(&gzip_bytes[..10], 1024).expect_err("truncated gzip");
    assert_eq!(err_short.code, "GZIP_INVALID");

    // 5. Gzip CRC32 and ISIZE mismatches fail cleanly
    let mut bad_crc = gzip_bytes.clone();
    let last_crc_byte = bad_crc.len() - 6;
    bad_crc[last_crc_byte] ^= 0xFF;
    let err_crc = decode_gzip_bounded(&bad_crc, 1024).expect_err("corrupt CRC must fail");
    assert_eq!(err_crc.tier, ErrorTier::Medium);
    assert_eq!(err_crc.code, "GZIP_CRC_MISMATCH");

    let mut bad_isize = gzip_bytes.clone();
    let last_idx = bad_isize.len() - 1;
    bad_isize[last_idx] ^= 0x01;
    let err_isize = decode_gzip_bounded(&bad_isize, 1024).expect_err("corrupt ISIZE must fail");
    assert_eq!(err_isize.tier, ErrorTier::Medium);
    assert_eq!(err_isize.code, "GZIP_ISIZE_MISMATCH");

    // 5b. Z_SYNC_FLUSH-terminated gzip without trailer and concatenated gzip members decode cleanly
    let mut sync_gzip = vec![0x1F, 0x8B, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0x03];
    sync_gzip.push(0x00);
    sync_gzip.extend_from_slice(&5u16.to_le_bytes());
    sync_gzip.extend_from_slice(&(!5u16).to_le_bytes());
    sync_gzip.extend_from_slice(b"hello");
    sync_gzip.push(0x00);
    sync_gzip.extend_from_slice(&[0x00, 0x00, 0xFF, 0xFF]);
    assert_eq!(
        decode_gzip_bounded(&sync_gzip, 1024).expect("sync-flush gzip"),
        b"hello"
    );

    let mut concat_gzip = gzip_bytes.clone();
    concat_gzip.extend_from_slice(&gzip_bytes);
    let mut expected_concat = plain.to_vec();
    expected_concat.extend_from_slice(plain);
    assert_eq!(
        decode_gzip_bounded(&concat_gzip, 1024).expect("concatenated gzip members"),
        expected_concat
    );

    // 5c. Unknown Content-Encoding tokens (e.g. CDN `base64` on raw bytes) pass through as identity
    let url_unknown_enc = ParsedUrl::parse("http://127.0.0.1/img.jpg", &limits).unwrap();
    let resp_unknown_enc = parse_http_response_bytes(
        b"HTTP/1.1 200 OK\r\nContent-Encoding: base64\r\nContent-Length: 4\r\n\r\n\xFF\xD8\xFF\xE0",
        url_unknown_enc,
        &limits,
    )
    .expect("unknown Content-Encoding passes through");
    assert_eq!(resp_unknown_enc.body, b"\xFF\xD8\xFF\xE0");

    // 6. 204 No Content returns empty body even with Content-Encoding: gzip
    let url_204 = ParsedUrl::parse("http://127.0.0.1/no-content", &limits).unwrap();
    let resp_204 = parse_http_response_bytes(
        b"HTTP/1.1 204 No Content\r\nContent-Encoding: gzip\r\n\r\n",
        url_204,
        &limits,
    )
    .expect("204 No Content must succeed with empty body");
    assert_eq!(resp_204.status, 204);
    assert!(resp_204.body.is_empty());

    // 7. Conflicting Content-Length and truncated body rejected
    let url_bad = ParsedUrl::parse("http://127.0.0.1/bad", &limits).unwrap();
    let err_conflict = parse_http_response_bytes(
        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Length: 8\r\n\r\nhello",
        url_bad.clone(),
        &limits,
    )
    .expect_err("conflicting Content-Length must fail");
    assert_eq!(err_conflict.tier, ErrorTier::Medium);
    assert_eq!(err_conflict.code, "HTTP_MALFORMED_RESPONSE");

    let err_trunc = parse_http_response_bytes(
        b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nhi",
        url_bad,
        &limits,
    )
    .expect_err("truncated Content-Length body must fail");
    assert_eq!(err_trunc.tier, ErrorTier::Medium);
    assert_eq!(err_trunc.code, "HTTP_TRUNCATED_BODY");
}

#[test]
fn slowloris_stalled_header_and_body_timeout() {
    let _log_scope = ScopedThreadLogDir::new_temp("net_slowloris");
    let limits = ResourceLimits {
        net_connect_timeout_ms: 300,
        net_read_timeout_ms: 140,
        ..ResourceLimits::strict_for_tests()
    };
    let client = HttpClient::new(limits);

    // Case A: Slowloris dribble during headers (1 byte every 50ms -> exceeds 140ms deadline)
    let stop_a = Arc::new(AtomicBool::new(false));
    let stop_a_srv = Arc::clone(&stop_a);
    let listener_a = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr_a = listener_a.local_addr().expect("addr");
    let handle_a = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener_a.accept() {
            let mut req = [0u8; 512];
            let _ = stream.read(&mut req);
            for &b in b"HTTP/1.1 200 OK\r\nX-Slow: yes\r\n\r\n" {
                if stop_a_srv.load(Ordering::Relaxed) {
                    break;
                }
                if stream.write_all(&[b]).is_err() {
                    break;
                }
                let _ = stream.flush();
                thread::sleep(Duration::from_millis(45));
            }
            while !stop_a_srv.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(10));
            }
        }
    });

    let err_a = client
        .get(&format!("http://{addr_a}/slow-hdr"))
        .expect_err("slowloris headers must time out");
    stop_a.store(true, Ordering::Relaxed);
    handle_a.join().expect("join");
    assert_eq!(err_a.tier, ErrorTier::Medium);
    assert_eq!(err_a.subsystem, Subsystem::Net);
    assert_eq!(err_a.code, "NET_TIMEOUT");

    // Case B: Stalled body after headers
    let stop_b = Arc::new(AtomicBool::new(false));
    let stop_b_srv = Arc::clone(&stop_b);
    let listener_b = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr_b = listener_b.local_addr().expect("addr");
    let handle_b = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener_b.accept() {
            let mut req = [0u8; 512];
            let _ = stream.read(&mut req);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npart");
            let _ = stream.flush();
            while !stop_b_srv.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(10));
            }
        }
    });

    let err_b = client
        .get(&format!("http://{addr_b}/slow-body"))
        .expect_err("stalled body must time out");
    stop_b.store(true, Ordering::Relaxed);
    handle_b.join().expect("join");
    assert_eq!(err_b.tier, ErrorTier::Medium);
    assert_eq!(err_b.subsystem, Subsystem::Net);
    assert_eq!(err_b.code, "NET_TIMEOUT");
}

#[test]
fn infinite_redirect_loop_exceeding_max_redirects_and_valid_redirect() {
    let _log_scope = ScopedThreadLogDir::new_temp("net_redirects");
    let limits = ResourceLimits {
        max_redirects: 3,
        ..ResourceLimits::strict_for_tests()
    };
    let client = HttpClient::new(limits);

    // Infinite loop
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let count = Arc::new(AtomicUsize::new(0));
    let count_srv = Arc::clone(&count);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);

    let handle = thread::spawn(move || {
        listener.set_nonblocking(true).expect("nonblocking");
        while !stop_srv.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
                    count_srv.fetch_add(1, Ordering::Relaxed);
                    let mut req = [0u8; 1024];
                    let _ = stream.read(&mut req);
                    let _ = stream.write_all(
                        b"HTTP/1.1 302 Found\r\nLocation: /loop\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    let _ = stream.flush();
                    let _ = stream.shutdown(std::net::Shutdown::Write);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let err = client
        .get(&format!("http://{addr}/start"))
        .expect_err("redirect loop must fail");
    stop.store(true, Ordering::Relaxed);
    handle.join().expect("join");
    assert_eq!(err.tier, ErrorTier::Medium);
    assert_eq!(err.subsystem, Subsystem::Net);
    assert_eq!(err.code, "HTTP_REDIRECTS");
    assert_eq!(count.load(Ordering::Relaxed), 4); // 1 initial + 3 redirects, rejected on 4th

    // Valid 2-hop redirect chain -> 200 OK
    let listener2 = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr2 = listener2.local_addr().expect("addr");
    let handle2 = thread::spawn(move || {
        for hop in 0..3 {
            if let Ok((mut stream, _)) = listener2.accept() {
                let mut req = [0u8; 1024];
                let _ = stream.read(&mut req);
                let resp: &[u8] = match hop {
                    0 => b"HTTP/1.1 301 Moved Permanently\r\nLocation: /step2\r\nContent-Length: 0\r\n\r\n",
                    1 => b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /final?ok=1\r\nContent-Length: 0\r\n\r\n",
                    _ => b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\narrived",
                };
                let _ = stream.write_all(resp);
                let _ = stream.flush();
            }
        }
    });

    let ok_resp = client
        .get(&format!("http://{addr2}/step1"))
        .expect("valid redirect chain must succeed");
    handle2.join().expect("join");
    assert_eq!(ok_resp.status, 200);
    assert_eq!(ok_resp.body, b"arrived");
    assert_eq!(
        ok_resp.final_url.as_str(),
        format!("http://{addr2}/final?ok=1")
    );
}

#[test]
fn malicious_redirect_to_file_scheme_blocked_at_high_tier() {
    let _log_scope = ScopedThreadLogDir::new_temp("net_file_redirect");
    let limits = ResourceLimits::strict_for_tests();
    let client = HttpClient::new(limits);

    let (base, handle) = spawn_single_response_server(
        b"HTTP/1.1 302 Found\r\nLocation: file:///etc/passwd\r\nContent-Length: 0\r\n\r\n".to_vec(),
    );

    let err = client
        .get(&format!("{base}/evil"))
        .expect_err("http -> file redirect must be blocked");
    handle.join().expect("join");
    assert_eq!(err.tier, ErrorTier::High);
    assert_eq!(err.subsystem, Subsystem::Net);
    assert_eq!(err.code, "ORIGIN_SCHEME_VIOLATION");
}

#[test]
fn rejects_oversized_content_length_infinite_chunked_and_header_limits() {
    let _log_scope = ScopedThreadLogDir::new_temp("net_size_limits");
    let limits = ResourceLimits {
        max_http_header_bytes: 256,
        max_http_headers: 4,
        max_http_body_bytes: 1024,
        ..ResourceLimits::strict_for_tests()
    };
    let dummy_url = ParsedUrl::parse("http://127.0.0.1/test", &limits).unwrap();

    // 1. Oversized Content-Length rejected before allocation
    let giant_cl = b"HTTP/1.1 200 OK\r\nContent-Length: 999999999999\r\n\r\n";
    let err_cl = parse_http_response_bytes(giant_cl, dummy_url.clone(), &limits)
        .expect_err("giant Content-Length must fail before allocation");
    assert_eq!(err_cl.tier, ErrorTier::Medium);
    assert_eq!(err_cl.code, "HTTP_BODY_BYTES");

    // 2. Oversized header bytes
    let big_header = format!("HTTP/1.1 200 OK\r\nX-Pad: {}\r\n\r\n", "A".repeat(300));
    let err_hb = parse_http_response_bytes(big_header.as_bytes(), dummy_url.clone(), &limits)
        .expect_err("oversized header bytes must fail");
    assert_eq!(err_hb.tier, ErrorTier::Medium);
    assert_eq!(err_hb.code, "HTTP_HEADER_BYTES");

    // 3. Too many header lines
    let many_headers =
        b"HTTP/1.1 200 OK\r\nA: 1\r\nB: 2\r\nC: 3\r\nD: 4\r\nE: 5\r\nContent-Length: 0\r\n\r\n";
    let err_hc = parse_http_response_bytes(many_headers, dummy_url, &limits)
        .expect_err("excessive header count must fail");
    assert_eq!(err_hc.tier, ErrorTier::Medium);
    assert_eq!(err_hc.code, "HTTP_HEADERS");

    // 4. Infinite chunked stream over localhost rejected at max_http_body_bytes
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handle = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut req = [0u8; 512];
            let _ = stream.read(&mut req);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
            let chunk = format!("100\r\n{}\r\n", "X".repeat(256));
            while !stop_srv.load(Ordering::Relaxed) {
                if stream.write_all(chunk.as_bytes()).is_err() {
                    break;
                }
                let _ = stream.flush();
            }
        }
    });

    let client = HttpClient::new(limits);
    let err_chunk = client
        .get(&format!("http://{addr}/infinite-chunk"))
        .expect_err("infinite chunked body must fail at limit");
    stop.store(true, Ordering::Relaxed);
    handle.join().expect("join");
    assert_eq!(err_chunk.tier, ErrorTier::Medium);
    assert_eq!(err_chunk.subsystem, Subsystem::Net);
    assert_eq!(err_chunk.code, "HTTP_BODY_BYTES");
}

#[test]
fn gzip_decompression_bomb_rejected_at_max_http_body_bytes() {
    let _log_scope = ScopedThreadLogDir::new_temp("net_gzip_bomb");
    let limits = ResourceLimits {
        max_http_body_bytes: 1024,
        ..ResourceLimits::strict_for_tests()
    };
    let client = HttpClient::new(limits);

    let uncompressed_bomb = vec![b'A'; 64 * 1024];
    let gzip_bomb = encode_test_gzip(&uncompressed_bomb, false);
    assert!(
        gzip_bomb.len() < limits.max_http_body_bytes,
        "wire payload ({}) must fit inside limit to prove post-decompression bomb guard",
        gzip_bomb.len()
    );

    let mut raw = format!(
        "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
        gzip_bomb.len()
    )
    .into_bytes();
    raw.extend_from_slice(&gzip_bomb);

    let (base, handle) = spawn_single_response_server(raw);
    let err = client
        .get(&format!("{base}/bomb.gz"))
        .expect_err("gzip decompression bomb must fail");
    handle.join().expect("join");
    assert_eq!(err.tier, ErrorTier::Medium);
    assert_eq!(err.subsystem, Subsystem::Net);
    assert_eq!(err.code, "HTTP_BODY_BYTES");

    // Also verify Content-Encoding: deflate bomb (zlib-wrapped) is rejected at max_http_body_bytes
    let zlib_bomb = encode_test_zlib(&uncompressed_bomb);
    assert!(zlib_bomb.len() < limits.max_http_body_bytes);
    let mut raw_zlib = format!(
        "HTTP/1.1 200 OK\r\nContent-Encoding: deflate\r\nContent-Length: {}\r\n\r\n",
        zlib_bomb.len()
    )
    .into_bytes();
    raw_zlib.extend_from_slice(&zlib_bomb);
    let bomb_url = ParsedUrl::parse("http://127.0.0.1/bomb.zz", &limits).unwrap();
    let err_zlib = parse_http_response_bytes(&raw_zlib, bomb_url, &limits)
        .expect_err("deflate decompression bomb must fail");
    assert_eq!(err_zlib.tier, ErrorTier::Medium);
    assert_eq!(err_zlib.subsystem, Subsystem::Net);
    assert_eq!(err_zlib.code, "HTTP_BODY_BYTES");
}

#[test]
fn fail_closed_tls_rejects_bogus_or_untrusted_local_listeners() {
    let _log_scope = ScopedThreadLogDir::new_temp("net_tls_fail_closed");
    let limits = ResourceLimits {
        net_connect_timeout_ms: 300,
        net_read_timeout_ms: 300,
        ..ResourceLimits::strict_for_tests()
    };
    let client = HttpClient::new(limits);

    // 1. Plaintext HTTP listener masquerading on https:// URL
    let (http_base, h1) =
        spawn_single_response_server(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".to_vec());
    let bogus_https = http_base.replacen("http://", "https://", 1);
    let err1 = client
        .get(&bogus_https)
        .expect_err("bogus plaintext TLS listener must fail closed");
    h1.join().expect("join");
    assert_eq!(err1.tier, ErrorTier::High);
    assert_eq!(err1.subsystem, Subsystem::Net);
    assert_eq!(err1.code, "TLS_HANDSHAKE_FAILED");

    // 2. Immediate-close TLS listener directly via connect_tls
    let listener2 = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr2 = listener2.local_addr().expect("addr");
    let h2 = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener2.accept() {
            let mut hello = [0u8; 512];
            let _ = stream.read(&mut hello);
            drop(stream);
        }
    });
    let stream2 = TcpStream::connect(addr2).expect("connect");
    let _ = stream2.set_read_timeout(Some(Duration::from_millis(300)));
    let err2 = connect_tls(stream2, "localhost")
        .expect_err("premature EOF during TLS handshake must fail closed");
    h2.join().expect("join");
    assert_eq!(err2.tier, ErrorTier::High);
    assert_eq!(err2.subsystem, Subsystem::Net);
    assert_eq!(err2.code, "TLS_HANDSHAKE_FAILED");

    // 3. Corrupt TLS handshake record sent in response to ClientHello
    let listener3 = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr3 = listener3.local_addr().expect("addr");
    let h3 = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener3.accept() {
            let mut hello = [0u8; 512];
            let _ = stream.read(&mut hello);
            // TLS record: Handshake (0x16), TLS 1.2 (0x03 0x03), length 8, bogus payload
            let _ = stream.write_all(&[
                0x16, 0x03, 0x03, 0x00, 0x08, 0x02, 0x00, 0x00, 0x04, 0xFF, 0xFF, 0xFF, 0xFF,
            ]);
            let _ = stream.flush();
        }
    });
    let stream3 = TcpStream::connect(addr3).expect("connect");
    let _ = stream3.set_read_timeout(Some(Duration::from_millis(300)));
    let err3 = connect_tls(stream3, "example.com")
        .expect_err("malformed TLS handshake record must fail closed");
    h3.join().expect("join");
    assert_eq!(err3.tier, ErrorTier::High);
    assert_eq!(err3.subsystem, Subsystem::Net);
    assert_eq!(err3.code, "TLS_HANDSHAKE_FAILED");
}

#[test]
fn cancellation_token_aborts_active_fetch_cleanly() {
    let _log_scope = ScopedThreadLogDir::new_temp("net_cancel");
    let limits = ResourceLimits {
        net_connect_timeout_ms: 500,
        net_read_timeout_ms: 5_000,
        ..ResourceLimits::strict_for_tests()
    };
    let client = HttpClient::new(limits);

    // Pre-cancelled token aborts before network connect
    let pre_cancel = CancellationToken::new();
    pre_cancel.cancel();
    assert!(pre_cancel.is_cancelled());
    let err_pre = client
        .get_with_cancel("http://127.0.0.1:1/never", Some(&pre_cancel))
        .expect_err("pre-cancelled token must abort immediately");
    assert_eq!(err_pre.tier, ErrorTier::Medium);
    assert_eq!(err_pre.code, "FETCH_CANCELLED");

    // Active stalled fetch aborted promptly by another thread
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let srv_handle = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut req = [0u8; 512];
            let _ = stream.read(&mut req);
            while !stop_srv.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(10));
            }
        }
    });

    let active_cancel = CancellationToken::new();
    let trigger = active_cancel.clone();
    let cancel_handle = thread::spawn(move || {
        thread::sleep(Duration::from_millis(35));
        trigger.cancel();
    });

    let start = Instant::now();
    let err_active = client
        .get_with_cancel(&format!("http://{addr}/stall"), Some(&active_cancel))
        .expect_err("active stalled fetch must cancel");
    let elapsed = start.elapsed();

    stop.store(true, Ordering::Relaxed);
    cancel_handle.join().expect("join cancel thread");
    srv_handle.join().expect("join server thread");

    assert_eq!(err_active.tier, ErrorTier::Medium);
    assert_eq!(err_active.subsystem, Subsystem::Net);
    assert_eq!(err_active.code, "FETCH_CANCELLED");
    assert!(
        elapsed < Duration::from_millis(1000),
        "cancellation took {elapsed:?}, expected prompt abort well before 5s timeout"
    );
}

#[test]
fn error_logs_redact_credentials_and_sensitive_headers() {
    let scope = ScopedThreadLogDir::new_temp("net_redaction_audit");
    let limits = ResourceLimits::strict_for_tests();

    // 1. Embedded URL credentials (direct parse + redirect)
    let _ = ParsedUrl::parse(
        "https://alice_secret_user:TopSecretPass999@example.com/private",
        &limits,
    )
    .expect_err("embedded URL credentials must fail");

    let (base, handle) = spawn_single_response_server(
        b"HTTP/1.1 302 Found\r\nLocation: http://bob_user:RedirectSecret77@127.0.0.1/ok\r\nContent-Length: 0\r\n\r\n".to_vec(),
    );
    let client = HttpClient::new(limits);
    let _ = client
        .get(&format!("{base}/redir-cred"))
        .expect_err("redirect with embedded credentials must fail");
    handle.join().expect("join");

    // 2. Malformed sensitive HTTP headers (Authorization, Cookie, Set-Cookie, Proxy-Authorization)
    let dummy_url = ParsedUrl::parse("http://127.0.0.1/hdr", &limits).unwrap();
    for bad_hdr in [
        b"HTTP/1.1 200 OK\r\nAuthorization: Bearer secret_jwt_token_xyz\0\r\n\r\n".as_slice(),
        b"HTTP/1.1 200 OK\r\nSet-Cookie: session=super_secret_cookie_val\0\r\n\r\n".as_slice(),
        b"HTTP/1.1 200 OK\r\nCookie: auth=cookie_secret_987\0\r\n\r\n".as_slice(),
        b"HTTP/1.1 200 OK\r\nProxy-Authorization: Basic proxy_secret_456\0\r\n\r\n".as_slice(),
    ] {
        let _ = parse_http_response_stream(bad_hdr, dummy_url.clone(), &limits)
            .expect_err("malformed sensitive header must fail");
    }

    let high_log =
        fs::read_to_string(scope.path().join("high.jsonl")).expect("high.jsonl must exist");
    assert!(high_log.contains("URL_CREDENTIALS_REJECTED"));
    assert!(high_log.contains("[REDACTED]"));
    for secret in [
        "alice_secret_user",
        "TopSecretPass999",
        "bob_user",
        "RedirectSecret77",
    ] {
        assert!(
            !high_log.contains(secret),
            "high.jsonl leaked secret '{secret}': {high_log}"
        );
    }

    let medium_log =
        fs::read_to_string(scope.path().join("medium.jsonl")).expect("medium.jsonl must exist");
    assert!(medium_log.contains("[REDACTED]"));
    for secret in [
        "secret_jwt_token_xyz",
        "super_secret_cookie_val",
        "cookie_secret_987",
        "proxy_secret_456",
    ] {
        assert!(
            !medium_log.contains(secret),
            "medium.jsonl leaked secret '{secret}': {medium_log}"
        );
    }
}

#[test]
fn validates_origin_string_and_fail_closed_cors_policy() {
    let scope = ScopedThreadLogDir::new_temp("net_cors_policy");
    let limits = ResourceLimits::strict_for_tests();

    let same_url = ParsedUrl::parse(
        "https://Example.COM:443/api/data.json?token=secret",
        &limits,
    )
    .expect("parse https url");
    assert_eq!(same_url.origin_string(), "https://example.com");

    let port_url = ParsedUrl::parse("http://127.0.0.1:8080/data", &limits).expect("parse port url");
    assert_eq!(port_url.origin_string(), "http://127.0.0.1:8080");

    let file_url = ParsedUrl::parse("file:///tmp/index.html", &limits).expect("parse file url");
    assert_eq!(file_url.origin_string(), "null");

    let mk_resp = |url: ParsedUrl, acao: Option<&str>| lumen_net::HttpResponse {
        final_url: url,
        status: 200,
        headers: acao
            .map(|v| vec![("Access-Control-Allow-Origin".to_string(), v.to_string())])
            .unwrap_or_default(),
        body: b"{}".to_vec(),
        referrer: None,
    };

    // Same-origin passes without ACAO.
    lumen_net::validate_cors_access("https://example.com", &mk_resp(same_url.clone(), None))
        .expect("same-origin allowed");

    // Cross-origin with wildcard or exact matching ACAO passes.
    lumen_net::validate_cors_access("https://app.example", &mk_resp(same_url.clone(), Some("*")))
        .expect("wildcard ACAO allowed");
    lumen_net::validate_cors_access(
        "https://app.example",
        &mk_resp(same_url.clone(), Some("https://app.example")),
    )
    .expect("exact ACAO allowed");

    // Cross-origin missing ACAO or mismatched ACAO fails closed with CORS_ORIGIN_DENIED.
    let err_missing =
        lumen_net::validate_cors_access("https://app.example", &mk_resp(same_url.clone(), None))
            .expect_err("missing ACAO must deny");
    assert_eq!(err_missing.tier, ErrorTier::Medium);
    assert_eq!(err_missing.subsystem, Subsystem::Net);
    assert_eq!(err_missing.code, "CORS_ORIGIN_DENIED");

    let err_mismatch = lumen_net::validate_cors_access(
        "https://app.example",
        &mk_resp(same_url.clone(), Some("https://other.example")),
    )
    .expect_err("mismatched ACAO must deny");
    assert_eq!(err_mismatch.code, "CORS_ORIGIN_DENIED");

    // "null" document origin must fail even against "null" target unless ACAO is "*".
    let err_null = lumen_net::validate_cors_access("null", &mk_resp(file_url, Some("null")))
        .expect_err("null origin must not self-match");
    assert_eq!(err_null.code, "CORS_ORIGIN_DENIED");

    let medium_log = fs::read_to_string(scope.path().join("medium.jsonl")).unwrap_or_default();
    assert!(medium_log.contains("CORS_ORIGIN_DENIED"));
}

#[test]
fn http_client_request_methods_head_no_body_and_limits() {
    let scope = ScopedThreadLogDir::new_temp("net_http_request");
    let limits = ResourceLimits::strict_for_tests();
    let client = HttpClient::new(limits);

    assert_eq!(
        lumen_net::HttpMethod::from_str_ci("patch"),
        Some(lumen_net::HttpMethod::Patch)
    );
    assert_eq!(lumen_net::HttpMethod::Patch.as_str(), "PATCH");
    assert_eq!(lumen_net::HttpMethod::from_str_ci("INVALID"), None);

    // POST request sends method, headers, Content-Length, and body.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind post server");
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut req_bytes = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = stream.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            req_bytes.extend_from_slice(&buf[..n]);
            if let Some(hdr_end) = req_bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                if req_bytes.len() >= hdr_end + 4 + 11 {
                    break;
                }
            }
        }
        let req = String::from_utf8_lossy(&req_bytes).to_string();
        assert!(
            req.starts_with("POST /api/items HTTP/1.1\r\n"),
            "got: {req}"
        );
        assert!(req.contains("X-Trace: trace-99\r\n"));
        assert!(req.contains("Content-Length: 11\r\n"));
        assert!(req.ends_with("\r\n\r\nhello-world"));
        stream
            .write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\n\r\nok")
            .unwrap();
    });

    let opts = lumen_net::HttpRequestOptions {
        method: lumen_net::HttpMethod::Post,
        headers: vec![
            ("Content-Type".to_string(), "text/plain".to_string()),
            ("X-Trace".to_string(), "trace-99".to_string()),
        ],
        body: Some(b"hello-world".to_vec()),
        referrer: None,
    };
    let resp = client
        .request(&format!("http://{addr}/api/items"), &opts, None)
        .expect("POST request should succeed");
    handle.join().unwrap();
    assert_eq!(resp.status, 201);
    assert_eq!(resp.body, b"ok");

    // HEAD response with Content-Length must not read a body.
    let (head_url, head_handle) =
        spawn_single_response_server(b"HTTP/1.1 200 OK\r\nContent-Length: 999999\r\n\r\n".to_vec());
    let head_resp = client
        .request(
            &head_url,
            &lumen_net::HttpRequestOptions {
                method: lumen_net::HttpMethod::Head,
                ..Default::default()
            },
            None,
        )
        .expect("HEAD response with Content-Length should succeed without reading body");
    head_handle.join().unwrap();
    assert_eq!(head_resp.status, 200);
    assert!(head_resp.body.is_empty());

    // 204 / 304 responses must not read a body.
    let (no_content_url, no_content_handle) = spawn_single_response_server(
        b"HTTP/1.1 204 No Content\r\nContent-Length: 500\r\n\r\n".to_vec(),
    );
    let resp_204 = client
        .request(&no_content_url, &Default::default(), None)
        .expect("204 should succeed without body");
    no_content_handle.join().unwrap();
    assert_eq!(resp_204.status, 204);
    assert!(resp_204.body.is_empty());

    let (not_mod_url, not_mod_handle) =
        spawn_single_response_server(b"HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\n\r\n".to_vec());
    let resp_304 = client
        .request(&not_mod_url, &Default::default(), None)
        .expect("304 should succeed without body");
    not_mod_handle.join().unwrap();
    assert_eq!(resp_304.status, 304);
    assert!(resp_304.body.is_empty());

    // Reject CRLF / NUL in request headers at ErrorTier::High without logging header values.
    let crlf_err = client
        .request(
            "http://127.0.0.1:9/test",
            &lumen_net::HttpRequestOptions {
                method: lumen_net::HttpMethod::Get,
                headers: vec![("X-Test".to_string(), "super_secret\r\nEvil: 1".to_string())],
                body: None,
                referrer: None,
            },
            None,
        )
        .unwrap_err();
    assert_eq!(crlf_err.tier, ErrorTier::High);
    assert_eq!(crlf_err.code, "INVALID_HTTP_HEADER");

    let nul_err = client
        .request(
            "http://127.0.0.1:9/test",
            &lumen_net::HttpRequestOptions {
                method: lumen_net::HttpMethod::Get,
                headers: vec![("X-Bad\0Name".to_string(), "another_secret".to_string())],
                body: None,
                referrer: None,
            },
            None,
        )
        .unwrap_err();
    assert_eq!(nul_err.tier, ErrorTier::High);
    assert_eq!(nul_err.code, "INVALID_HTTP_HEADER");

    let high_log = fs::read_to_string(scope.path().join("high.jsonl")).unwrap();
    assert!(high_log.contains("INVALID_HTTP_HEADER"));
    assert!(!high_log.contains("super_secret"));
    assert!(!high_log.contains("another_secret"));

    // Request header count, header bytes, and body bytes limits.
    let small_limits = ResourceLimits {
        max_http_headers: 1,
        max_http_header_bytes: 16,
        max_http_body_bytes: 4,
        ..limits
    };
    let small_client = HttpClient::new(small_limits);

    let err_hdrs = small_client
        .request(
            "http://127.0.0.1:9/test",
            &lumen_net::HttpRequestOptions {
                method: lumen_net::HttpMethod::Get,
                headers: vec![
                    ("A".to_string(), "1".to_string()),
                    ("B".to_string(), "2".to_string()),
                ],
                body: None,
                referrer: None,
            },
            None,
        )
        .unwrap_err();
    assert_eq!(err_hdrs.code, "HTTP_HEADERS");

    let err_hdr_bytes = small_client
        .request(
            "http://127.0.0.1:9/test",
            &lumen_net::HttpRequestOptions {
                method: lumen_net::HttpMethod::Get,
                headers: vec![("X-Long-Header".to_string(), "1234567890".to_string())],
                body: None,
                referrer: None,
            },
            None,
        )
        .unwrap_err();
    assert_eq!(err_hdr_bytes.code, "HTTP_HEADER_BYTES");

    let err_body = small_client
        .request(
            "http://127.0.0.1:9/test",
            &lumen_net::HttpRequestOptions {
                method: lumen_net::HttpMethod::Post,
                headers: vec![],
                body: Some(vec![1, 2, 3, 4, 5]),
                referrer: None,
            },
            None,
        )
        .unwrap_err();
    assert_eq!(err_body.code, "HTTP_BODY_BYTES");
}

#[test]
fn cors_preflight_detection_and_validation() {
    let _scope = ScopedThreadLogDir::new_temp("net_cors_preflight");
    let limits = ResourceLimits::strict_for_tests();

    assert!(!lumen_net::requires_cors_preflight(
        lumen_net::HttpMethod::Get,
        &[("Accept".to_string(), "application/json".to_string())]
    ));
    assert!(!lumen_net::requires_cors_preflight(
        lumen_net::HttpMethod::Post,
        &[(
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded; charset=utf-8".to_string()
        )]
    ));
    assert!(lumen_net::requires_cors_preflight(
        lumen_net::HttpMethod::Post,
        &[("Content-Type".to_string(), "application/json".to_string())]
    ));
    assert!(lumen_net::requires_cors_preflight(
        lumen_net::HttpMethod::Put,
        &[]
    ));
    assert!(lumen_net::requires_cors_preflight(
        lumen_net::HttpMethod::Get,
        &[("Authorization".to_string(), "Bearer tok".to_string())]
    ));

    let preflight_url = ParsedUrl::parse("https://api.example/v1/items", &limits).unwrap();
    let ok_preflight = lumen_net::HttpResponse {
        final_url: preflight_url.clone(),
        status: 204,
        headers: vec![
            (
                "Access-Control-Allow-Origin".to_string(),
                "https://app.example".to_string(),
            ),
            (
                "Access-Control-Allow-Methods".to_string(),
                "GET, PUT, DELETE".to_string(),
            ),
            (
                "Access-Control-Allow-Headers".to_string(),
                "Content-Type, X-Api-Key".to_string(),
            ),
        ],
        body: Vec::new(),
        referrer: None,
    };
    let req_headers = vec![
        ("Content-Type".to_string(), "application/json".to_string()),
        ("X-Api-Key".to_string(), "k".to_string()),
    ];
    lumen_net::validate_cors_preflight(
        "https://app.example",
        lumen_net::HttpMethod::Put,
        &req_headers,
        &ok_preflight,
    )
    .expect("valid preflight should pass");

    let bad_method = lumen_net::validate_cors_preflight(
        "https://app.example",
        lumen_net::HttpMethod::Patch,
        &req_headers,
        &ok_preflight,
    )
    .unwrap_err();
    assert_eq!(bad_method.tier, ErrorTier::Medium);
    assert_eq!(bad_method.code, "CORS_PREFLIGHT_DENIED");

    let bad_header = lumen_net::validate_cors_preflight(
        "https://app.example",
        lumen_net::HttpMethod::Put,
        &[("X-Disallowed".to_string(), "1".to_string())],
        &ok_preflight,
    )
    .unwrap_err();
    assert_eq!(bad_header.code, "CORS_PREFLIGHT_DENIED");

    let bad_status = lumen_net::HttpResponse {
        status: 403,
        ..ok_preflight
    };
    let err_status = lumen_net::validate_cors_preflight(
        "https://app.example",
        lumen_net::HttpMethod::Put,
        &req_headers,
        &bad_status,
    )
    .unwrap_err();
    assert_eq!(err_status.code, "CORS_PREFLIGHT_DENIED");
}
