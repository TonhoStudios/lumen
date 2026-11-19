#![forbid(unsafe_code)]

//! Typed IPC protocol and channel abstraction for Lumen processes.

pub mod channel;
pub mod protocol;

pub use channel::{in_process_pair, InProcessEndpoint, IpcChannel, IpcMessage};
pub use protocol::{
    decode_content_to_host, decode_frame, decode_host_to_content, decode_host_to_net,
    decode_net_to_host, encode_content_to_host, encode_frame, encode_host_to_content,
    encode_host_to_net, encode_net_to_host, ContentToHost, HostToContent, HostToNet, NetToHost,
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
}
