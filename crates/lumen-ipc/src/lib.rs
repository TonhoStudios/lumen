#![forbid(unsafe_code)]

//! Typed IPC protocol and channel abstraction for Lumen processes.

pub mod channel;
pub mod os_channel;
pub mod protocol;

pub use channel::{in_process_pair, InProcessEndpoint, IpcChannel, IpcMessage};
pub use os_channel::{os_ipc_pair, read_lipc_frame, write_lipc_frame, OsIpcChannel, OsIpcPair};
pub use protocol::{
    decode_content_to_host, decode_frame, decode_host_to_content, decode_host_to_net,
    decode_net_to_host, encode_content_to_host, encode_frame, encode_host_to_content,
    encode_host_to_net, encode_net_to_host, ContentToHost, FetchReferrer, HostToContent, HostToNet,
    NetToHost,
};

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use lumen_display::{Color, DisplayItem, DisplayList, Rect};
    use lumen_error::{ErrorTier, ScopedThreadLogDir};
    use lumen_limits::ResourceLimits;

    use super::*;

    #[test]
    fn in_process_roundtrip_load_document_and_frame_ready() {
        let limits = ResourceLimits::strict_for_tests();
        let (host, content) = in_process_pair::<HostToContent, ContentToHost>(limits);

        let load_msg = HostToContent::LoadDocument {
            html: "<html><body><h1>Lumen</h1></body></html>".to_string(),
            viewport_width: 800,
            viewport_height: 600,
        };
        let sent_bytes = host.send(&load_msg).expect("send LoadDocument");
        assert!(sent_bytes > 8);
        assert_eq!(content.recv().expect("recv LoadDocument"), load_msg);
        assert_eq!(content.try_recv().expect("empty try_recv"), None);

        let mut list = DisplayList::new(800, 600, Color::WHITE);
        list.push_item(
            DisplayItem::FillRect {
                rect: Rect::new(10.0, 20.0, 100.0, 40.0),
                color: Color::rgba(255, 0, 0, 255),
                radii: Default::default(),
            },
            &limits,
        )
        .unwrap();

        let frame_msg = ContentToHost::FrameReady(list);
        let frame_bytes = content.send(&frame_msg).expect("send FrameReady");
        assert!(frame_bytes > 28);
        assert_eq!(
            host.try_recv().expect("try_recv FrameReady"),
            Some(frame_msg)
        );
    }

    #[test]
    fn roundtrips_all_protocol_message_types() {
        let limits = ResourceLimits::strict_for_tests();

        let htc_cases = [
            HostToContent::Resize {
                width: 1024,
                height: 768,
            },
            HostToContent::Scroll {
                delta_x: -12.5,
                delta_y: 48.0,
            },
            HostToContent::PointerEvent {
                x: 150.0,
                y: 220.5,
                pressed: true,
            },
            HostToContent::Shutdown,
            HostToContent::NavigateBack,
            HostToContent::NavigateForward,
            HostToContent::KeyInput {
                key_code: 9,
                shift: false,
                alt: false,
            },
            HostToContent::TextInput {
                text: "Lumen".to_string(),
            },
            HostToContent::FocusNode { node_id: Some(7) },
            HostToContent::FocusNode { node_id: None },
            HostToContent::PingSandbox,
            HostToContent::SimulateCrash,
        ];
        for msg in htc_cases {
            let bytes = encode_host_to_content(&msg, &limits).unwrap();
            assert_eq!(&bytes[..4], b"LIPC");
            match msg {
                HostToContent::NavigateBack => assert_eq!(bytes[8], 5),
                HostToContent::NavigateForward => assert_eq!(bytes[8], 6),
                _ => {}
            }
            assert_eq!(decode_host_to_content(&bytes, &limits).unwrap(), msg);
        }

        // Also verify in_process_pair channel roundtrip for NavigateBack and NavigateForward.
        let (host, content) = in_process_pair::<HostToContent, ContentToHost>(limits);
        host.send(&HostToContent::NavigateBack).unwrap();
        host.send(&HostToContent::NavigateForward).unwrap();
        assert_eq!(content.recv().unwrap(), HostToContent::NavigateBack);
        assert_eq!(content.recv().unwrap(), HostToContent::NavigateForward);

        let cth_cases = [
            ContentToHost::RequestResource {
                url: "https://example.com/style.css".to_string(),
            },
            ContentToHost::Navigate {
                url: "https://example.com/next".to_string(),
            },
            ContentToHost::ErrorEvent {
                tier: ErrorTier::Medium,
                code: "HTML_TRUNCATED".to_string(),
                message: "node budget reached".to_string(),
            },
            ContentToHost::SandboxStatus {
                pid: 4242,
                sandboxed: true,
                fs_blocked: true,
                net_blocked: true,
                gpu_blocked: true,
                estimated_mem_bytes: 1_048_576,
            },
        ];
        for msg in cth_cases {
            let bytes = encode_content_to_host(&msg, &limits).unwrap();
            assert_eq!(decode_content_to_host(&bytes, &limits).unwrap(), msg);
        }

        let fetch = HostToNet::Fetch {
            request_id: 99,
            url: "https://example.com".to_string(),
        };
        let fetch_bytes = encode_host_to_net(&fetch, &limits).unwrap();
        assert_eq!(decode_host_to_net(&fetch_bytes, &limits).unwrap(), fetch);

        let cancel = HostToNet::CancelFetch { request_id: 99 };
        let cancel_bytes = encode_host_to_net(&cancel, &limits).unwrap();
        assert_eq!(decode_host_to_net(&cancel_bytes, &limits).unwrap(), cancel);

        let chunk = NetToHost::ResponseChunk {
            request_id: 99,
            data: vec![1, 2, 3, 4],
        };
        let chunk_bytes = encode_net_to_host(&chunk, &limits).unwrap();
        assert_eq!(decode_net_to_host(&chunk_bytes, &limits).unwrap(), chunk);

        let end = NetToHost::ResponseEnd {
            request_id: 99,
            status: 200,
        };
        let end_bytes = encode_net_to_host(&end, &limits).unwrap();
        assert_eq!(decode_net_to_host(&end_bytes, &limits).unwrap(), end);

        let fetch_err = NetToHost::FetchError {
            request_id: 99,
            tier: ErrorTier::High,
            code: "TLS_HANDSHAKE_FAILED".to_string(),
            message: "certificate expired".to_string(),
        };
        let err_bytes = encode_net_to_host(&fetch_err, &limits).unwrap();
        assert_eq!(decode_net_to_host(&err_bytes, &limits).unwrap(), fetch_err);

        let fetch_req_no_body = HostToNet::FetchRequest {
            request_id: 100,
            url: "https://example.com/data".to_string(),
            method: "HEAD".to_string(),
            headers: vec![("Accept".to_string(), "application/json".to_string())],
            body: None,
            referrer: None,
        };
        let req_no_body_bytes = encode_host_to_net(&fetch_req_no_body, &limits).unwrap();
        assert_eq!(req_no_body_bytes[8], 2);
        assert_eq!(
            decode_host_to_net(&req_no_body_bytes, &limits).unwrap(),
            fetch_req_no_body
        );

        let fetch_req_body = HostToNet::FetchRequest {
            request_id: 101,
            url: "https://example.com/submit".to_string(),
            method: "POST".to_string(),
            headers: vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("X-Trace".to_string(), "abc123".to_string()),
            ],
            body: Some(br#"{"ok":true}"#.to_vec()),
            referrer: None,
        };
        let req_body_bytes = encode_host_to_net(&fetch_req_body, &limits).unwrap();
        assert_eq!(req_body_bytes[8], 2);
        assert_eq!(
            decode_host_to_net(&req_body_bytes, &limits).unwrap(),
            fetch_req_body
        );
    }

    #[test]
    fn fetch_request_enforces_url_header_body_and_frame_limits() {
        let _scope = ScopedThreadLogDir::new_temp("ipc_fetch_request_limits");
        let base_limits = ResourceLimits::strict_for_tests();

        // UrlBytes
        let url_limits = ResourceLimits {
            max_url_bytes: 16,
            ..base_limits
        };
        let over_url = HostToNet::FetchRequest {
            request_id: 1,
            url: "https://example.com/too-long".to_string(),
            method: "GET".to_string(),
            headers: vec![],
            body: None,
            referrer: None,
        };
        let err_url = encode_host_to_net(&over_url, &url_limits).unwrap_err();
        assert_eq!(err_url.code, "URL_BYTES");

        // HttpHeaders
        let hdr_count_limits = ResourceLimits {
            max_http_headers: 1,
            ..base_limits
        };
        let over_hdr_count = HostToNet::FetchRequest {
            request_id: 2,
            url: "https://example.com".to_string(),
            method: "GET".to_string(),
            headers: vec![
                ("A".to_string(), "1".to_string()),
                ("B".to_string(), "2".to_string()),
            ],
            body: None,
            referrer: None,
        };
        let err_hdr_count = encode_host_to_net(&over_hdr_count, &hdr_count_limits).unwrap_err();
        assert_eq!(err_hdr_count.code, "HTTP_HEADERS");

        // HttpHeaderBytes
        let hdr_bytes_limits = ResourceLimits {
            max_http_header_bytes: 8,
            ..base_limits
        };
        let over_hdr_bytes = HostToNet::FetchRequest {
            request_id: 3,
            url: "https://example.com".to_string(),
            method: "GET".to_string(),
            headers: vec![("X-Long".to_string(), "123456".to_string())],
            body: None,
            referrer: None,
        };
        let err_hdr_bytes = encode_host_to_net(&over_hdr_bytes, &hdr_bytes_limits).unwrap_err();
        assert_eq!(err_hdr_bytes.code, "HTTP_HEADER_BYTES");

        // HttpBodyBytes
        let body_limits = ResourceLimits {
            max_http_body_bytes: 4,
            ..base_limits
        };
        let over_body = HostToNet::FetchRequest {
            request_id: 4,
            url: "https://example.com".to_string(),
            method: "POST".to_string(),
            headers: vec![],
            body: Some(vec![1, 2, 3, 4, 5]),
            referrer: None,
        };
        let err_body = encode_host_to_net(&over_body, &body_limits).unwrap_err();
        assert_eq!(err_body.code, "HTTP_BODY_BYTES");

        // Decode-side limit enforcement (encode with permissive limits, decode with stricter limits).
        let encoded_valid = encode_host_to_net(&over_body, &base_limits).unwrap();
        let err_decode_body = decode_host_to_net(&encoded_valid, &body_limits).unwrap_err();
        assert_eq!(err_decode_body.code, "HTTP_BODY_BYTES");

        // IpcFrameBytes
        let frame_limits = ResourceLimits {
            max_ipc_frame_bytes: 32,
            ..base_limits
        };
        let err_frame = encode_host_to_net(&over_body, &frame_limits).unwrap_err();
        assert_eq!(err_frame.code, "IPC_FRAME_TOO_LARGE");
    }

    #[test]
    fn rejects_oversized_and_corrupt_frames_logging_high_tier() {
        let scope = ScopedThreadLogDir::new_temp("ipc_errors");
        let tiny_limits = ResourceLimits {
            max_ipc_frame_bytes: 32,
            ..ResourceLimits::strict_for_tests()
        };

        let oversized = HostToContent::LoadDocument {
            html: "a".repeat(64),
            viewport_width: 100,
            viewport_height: 100,
        };
        let err_send = encode_host_to_content(&oversized, &tiny_limits).unwrap_err();
        assert_eq!(err_send.tier, ErrorTier::High);
        assert_eq!(err_send.code, "IPC_FRAME_TOO_LARGE");

        let valid_frame = encode_host_to_content(&HostToContent::Shutdown, &tiny_limits).unwrap();
        let mut bad_magic = valid_frame.clone();
        bad_magic[0] = b'Z';
        let err_magic = decode_host_to_content(&bad_magic, &tiny_limits).unwrap_err();
        assert_eq!(err_magic.tier, ErrorTier::High);
        assert_eq!(err_magic.code, "IPC_CORRUPT_FRAME");

        let mut bad_len = valid_frame.clone();
        bad_len[4..8].copy_from_slice(&999u32.to_le_bytes());
        let err_len = decode_frame(&bad_len, &tiny_limits).unwrap_err();
        assert_eq!(err_len.tier, ErrorTier::High);
        assert_eq!(err_len.code, "IPC_CORRUPT_FRAME");

        let err_too_big_decode = decode_frame(&[0u8; 40], &tiny_limits).unwrap_err();
        assert_eq!(err_too_big_decode.tier, ErrorTier::High);
        assert_eq!(err_too_big_decode.code, "IPC_CORRUPT_FRAME");

        // Oversized FrameReady must also fail with ErrorTier::High.
        let mut big_list = DisplayList::new(100, 100, Color::WHITE);
        big_list
            .push_item(
                DisplayItem::FillRect {
                    rect: Rect::new(0.0, 0.0, 10.0, 10.0),
                    color: Color::BLACK,
                    radii: Default::default(),
                },
                &ResourceLimits::strict_for_tests(),
            )
            .unwrap();
        let err_frame_ready =
            encode_content_to_host(&ContentToHost::FrameReady(big_list), &tiny_limits).unwrap_err();
        assert_eq!(err_frame_ready.tier, ErrorTier::High);
        assert_eq!(err_frame_ready.code, "IPC_FRAME_TOO_LARGE");

        // Disconnected channel must log ErrorTier::High.
        let (ep_a, ep_b) = in_process_pair::<HostToContent, ContentToHost>(tiny_limits);
        drop(ep_b);
        let err_closed = ep_a.send(&HostToContent::Shutdown).unwrap_err();
        assert_eq!(err_closed.tier, ErrorTier::High);
        assert_eq!(err_closed.code, "IPC_CHANNEL_CLOSED");

        // Also test receiving corrupt bytes through InProcessEndpoint.
        let (raw_tx, raw_rx) = mpsc::channel();
        let (dummy_tx, _dummy_rx) = mpsc::channel();
        let endpoint: InProcessEndpoint<HostToContent, ContentToHost> =
            InProcessEndpoint::new(dummy_tx, raw_rx, tiny_limits);
        raw_tx.send(bad_magic).unwrap();
        let err_recv = endpoint.recv().unwrap_err();
        assert_eq!(err_recv.tier, ErrorTier::High);
        assert_eq!(err_recv.code, "IPC_CORRUPT_FRAME");

        let high_log = std::fs::read_to_string(scope.path().join("high.jsonl")).unwrap();
        assert!(high_log.contains("IPC_FRAME_TOO_LARGE"));
        assert!(high_log.contains("IPC_CORRUPT_FRAME"));
    }

    #[test]
    fn os_ipc_pair_roundtrips_and_enforces_header_bounds_without_spurious_teardown_errors() {
        use std::io::Cursor;

        let scope = ScopedThreadLogDir::new_temp("os_ipc_channel");
        let limits = ResourceLimits::strict_for_tests();

        {
            let (host, content) =
                os_ipc_pair::<HostToContent, ContentToHost>(limits).expect("create OS IPC pair");

            host.send(&HostToContent::PingSandbox).unwrap();
            assert_eq!(content.recv().unwrap(), HostToContent::PingSandbox);

            let status = ContentToHost::SandboxStatus {
                pid: 1337,
                sandboxed: true,
                fs_blocked: true,
                net_blocked: true,
                gpu_blocked: true,
                estimated_mem_bytes: 512_000,
            };
            content.send(&status).unwrap();
            assert_eq!(host.recv().unwrap(), status);

            host.send(&HostToContent::SimulateCrash).unwrap();
            assert_eq!(content.recv().unwrap(), HostToContent::SimulateCrash);
        }

        // Dropping an idle OsIpcChannel pair cleanly must not log spurious IPC_CHANNEL_CLOSED.
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(!scope.path().join("high.jsonl").exists());

        // Malicious 4 GiB LIPC header must be rejected before attempting payload allocation.
        let mut huge_header = Vec::from(*b"LIPC");
        huge_header.extend_from_slice(&u32::MAX.to_le_bytes());
        let mut cursor = Cursor::new(huge_header);
        let err_large = read_lipc_frame(&mut cursor, &limits).unwrap_err();
        assert_eq!(err_large.tier, ErrorTier::High);
        assert_eq!(err_large.code, "IPC_FRAME_TOO_LARGE");

        // Invalid magic header must fail immediately with IPC_CORRUPT_FRAME.
        let mut bad_magic = Cursor::new(Vec::from(*b"NOPE1234"));
        let err_magic = read_lipc_frame(&mut bad_magic, &limits).unwrap_err();
        assert_eq!(err_magic.tier, ErrorTier::High);
        assert_eq!(err_magic.code, "IPC_CORRUPT_FRAME");

        // Poll after remote OS stream closes reports IPC_CHANNEL_CLOSED.
        let (peer_closed_tx, _dummy_rx) = {
            let (a, b) = os_ipc_pair::<HostToContent, ContentToHost>(limits).unwrap();
            drop(b);
            (a, ())
        };
        let err_closed = peer_closed_tx.recv().unwrap_err();
        assert_eq!(err_closed.tier, ErrorTier::High);
        assert_eq!(err_closed.code, "IPC_CHANNEL_CLOSED");
    }

    #[test]
    fn dropping_os_ipc_channel_mid_payload_does_not_log_corrupt_frame() {
        use std::io::Write;
        use std::net::{TcpListener, TcpStream};

        let scope = ScopedThreadLogDir::new_temp("os_ipc_drop_mid_payload");
        let limits = ResourceLimits::strict_for_tests();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut peer = TcpStream::connect(addr).unwrap();
        let (server_stream, _) = listener.accept().unwrap();

        let channel: OsIpcChannel<HostToContent, ContentToHost> =
            OsIpcChannel::from_tcp_stream(server_stream, limits).unwrap();

        // Send a valid LIPC header declaring a 1024-byte payload, plus only 4 payload bytes,
        // so the reader thread blocks mid-payload inside read_exact.
        let mut partial = Vec::from(*b"LIPC");
        partial.extend_from_slice(&1024u32.to_le_bytes());
        partial.extend_from_slice(&[1, 2, 3, 4]);
        peer.write_all(&partial).unwrap();
        peer.flush().unwrap();

        std::thread::sleep(std::time::Duration::from_millis(25));
        // Dropping the channel shuts down the socket intentionally; it must not log IPC_CORRUPT_FRAME.
        drop(channel);
        std::thread::sleep(std::time::Duration::from_millis(40));
        drop(peer);

        assert!(
            !scope.path().join("high.jsonl").exists(),
            "dropping OsIpcChannel during an in-flight payload read must not log IPC_CORRUPT_FRAME"
        );
    }
}
