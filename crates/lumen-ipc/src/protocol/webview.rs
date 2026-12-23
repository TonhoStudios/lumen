use super::{
    check_ipc_limit, corrupt_frame, read_policy, LimitKind, LumenError, PayloadReader,
    PayloadWriter, ReferrerPolicy, ResourceLimits,
};
use lumen_window::{KeyCode, MouseButton, WindowEvent};

#[derive(Debug, Default, Clone, PartialEq)]
pub struct ViewInfo {
    pub title: String,
    pub value: String,
    pub navigate: String,
    /// How much of the page's address the server at `navigate` may see.
    pub navigate_policy: ReferrerPolicy,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ViewAsset {
    Style(String),
    Script(String),
    Font(Vec<u8>),
    /// Encoded image bytes (PNG, JPEG, GIF, WebP or SVG). The content process decodes them, so
    /// the host never parses untrusted image formats.
    Image(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ViewDocument {
    pub html: String,
    pub url: String,
    /// What `document.referrer` says; empty when the page has no referrer.
    pub referrer: String,
    /// The policy of the `Referrer-Policy` header the page came with.
    pub referrer_policy: Option<ReferrerPolicy>,
    pub width: u32,
    pub height: u32,
    pub assets: Vec<(String, ViewAsset)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ViewRequest {
    Document(ViewDocument),
    /// One subresource of the next [`ViewRequest::Document`], sent in its own frame so that no
    /// frame has to hold a whole page. The content process does not answer it.
    Asset(String, ViewAsset),
    Evaluate(String),
    Load {
        html: String,
        width: u32,
        height: u32,
    },
    Tick(u64),
    Event(WindowEvent),
}

// The order is part of the wire format. Append new values at the end.
const KEYS: &[KeyCode] = {
    use KeyCode::*;
    &[
        Up, Down, Left, Right, PageUp, PageDown, Home, End, Backspace, Delete, Escape, Tab, Enter,
        Space,
    ]
};
const BUTTONS: &[MouseButton] = {
    use MouseButton::*;
    &[Left, Right, Middle, Back, Forward]
};

fn index<T: PartialEq>(table: &[T], value: &T) -> Result<u8, LumenError> {
    table
        .iter()
        .position(|v| v == value)
        .and_then(|i| u8::try_from(i).ok())
        .ok_or_else(|| corrupt_frame("unsupported input"))
}

fn item<T: Copy>(table: &[T], i: u8) -> Result<T, LumenError> {
    table
        .get(i as usize)
        .copied()
        .ok_or_else(|| corrupt_frame("invalid input index"))
}

fn finite(n: f32) -> Result<f32, LumenError> {
    if n.is_finite() {
        Ok(n)
    } else {
        Err(corrupt_frame("non-finite coordinate"))
    }
}

fn encode_asset(w: &mut PayloadWriter, key: &str, item: &ViewAsset) -> Result<(), LumenError> {
    w.write_str(key)?;
    match item {
        ViewAsset::Style(s) => {
            w.write_u8(0)?;
            w.write_str(s)
        }
        ViewAsset::Script(s) => {
            w.write_u8(1)?;
            w.write_str(s)
        }
        ViewAsset::Font(b) => {
            w.write_u8(2)?;
            w.write_bytes_with_len(b)
        }
        ViewAsset::Image(b) => {
            w.write_u8(4)?;
            w.write_bytes_with_len(b)
        }
    }
}

fn decode_asset(r: &mut PayloadReader<'_>) -> Result<(String, ViewAsset), LumenError> {
    let key = r.read_string()?;
    let asset = match r.read_u8()? {
        0 => ViewAsset::Style(r.read_string()?),
        1 => ViewAsset::Script(r.read_string()?),
        2 => ViewAsset::Font(r.read_bytes_with_len()?.to_vec()),
        // Tag 3 carried decoded pixels and is no longer accepted.
        4 => ViewAsset::Image(r.read_bytes_with_len()?.to_vec()),
        _ => return Err(corrupt_frame("asset kind")),
    };
    Ok((key, asset))
}

impl ViewRequest {
    pub(super) fn encode(
        &self,
        w: &mut PayloadWriter,
        limits: &ResourceLimits,
    ) -> Result<(), LumenError> {
        use WindowEvent::*;
        match self {
            Self::Evaluate(source) => {
                w.write_u8(14)?;
                w.write_str(source)
            }
            Self::Document(doc) => {
                w.write_u8(15)?;
                w.write_u32(doc.width)?;
                w.write_u32(doc.height)?;
                w.write_str(&doc.url)?;
                w.write_str(&doc.html)?;
                check_ipc_limit(
                    LimitKind::UrlBytes,
                    doc.referrer.len(),
                    limits.max_url_bytes,
                )?;
                w.write_str(&doc.referrer)?;
                w.write_bool(doc.referrer_policy.is_some())?;
                if let Some(policy) = doc.referrer_policy {
                    w.write_u8(policy.code())?;
                }
                w.write_u32(
                    u32::try_from(doc.assets.len()).map_err(|_| corrupt_frame("asset count"))?,
                )?;
                for (key, item) in &doc.assets {
                    encode_asset(w, key, item)?;
                }
                Ok(())
            }
            Self::Asset(key, item) => {
                w.write_u8(16)?;
                encode_asset(w, key, item)
            }
            Self::Load {
                html,
                width,
                height,
            } => {
                w.write_u8(0)?;
                w.write_str(html)?;
                w.write_u32(*width)?;
                w.write_u32(*height)
            }
            Self::Tick(ms) => {
                w.write_u8(1)?;
                w.write_u64(*ms)
            }
            Self::Event(event) => match event {
                Resize { width, height } => {
                    w.write_u8(2)?;
                    w.write_u32(*width)?;
                    w.write_u32(*height)
                }
                Scroll { delta_x, delta_y } => {
                    w.write_u8(3)?;
                    w.write_f32(finite(*delta_x)?)?;
                    w.write_f32(finite(*delta_y)?)
                }
                MouseMove { x, y } => {
                    w.write_u8(4)?;
                    w.write_f32(finite(*x)?)?;
                    w.write_f32(finite(*y)?)
                }
                MouseDown { x, y, button } | MouseUp { x, y, button } => {
                    w.write_u8(if matches!(event, MouseDown { .. }) {
                        5
                    } else {
                        6
                    })?;
                    w.write_f32(finite(*x)?)?;
                    w.write_f32(finite(*y)?)?;
                    w.write_u8(index(BUTTONS, button)?)
                }
                KeyDown { key, alt } => {
                    w.write_u8(7)?;
                    w.write_u8(index(KEYS, key)?)?;
                    w.write_bool(*alt)
                }
                ModifiedKeyDown {
                    key,
                    shift,
                    control,
                } => {
                    w.write_u8(8)?;
                    w.write_u8(index(KEYS, key)?)?;
                    w.write_bool(*shift)?;
                    w.write_bool(*control)
                }
                TextInput { ch } => {
                    w.write_u8(9)?;
                    w.write_u32(*ch as u32)
                }
                FocusChanged { focused } => {
                    w.write_u8(10)?;
                    w.write_bool(*focused)
                }
                NavigateBack => w.write_u8(11),
                NavigateForward => w.write_u8(12),
                CloseRequested => w.write_u8(13),
            },
        }
    }

    pub(super) fn decode(
        r: &mut PayloadReader<'_>,
        limits: &ResourceLimits,
    ) -> Result<Self, LumenError> {
        use WindowEvent::*;
        let tag = r.read_u8()?;
        Ok(Self::Event(match tag {
            0 => {
                return Ok(Self::Load {
                    html: r.read_string()?,
                    width: r.read_u32()?,
                    height: r.read_u32()?,
                })
            }
            14 => return Ok(Self::Evaluate(r.read_string()?)),
            16 => {
                let (key, asset) = decode_asset(r)?;
                return Ok(Self::Asset(key, asset));
            }
            15 => {
                let width = r.read_u32()?;
                let height = r.read_u32()?;
                let url = r.read_string()?;
                let html = r.read_string()?;
                let referrer = r.read_string()?;
                check_ipc_limit(LimitKind::UrlBytes, referrer.len(), limits.max_url_bytes)?;
                let referrer_policy = r.read_bool()?.then(|| read_policy(r)).transpose()?;
                let count = r.read_u32()?;
                if count > 4096 {
                    return Err(corrupt_frame("asset count"));
                }
                let mut assets = Vec::new();
                for _ in 0..count {
                    assets.push(decode_asset(r)?);
                }
                return Ok(Self::Document(ViewDocument {
                    width,
                    height,
                    url,
                    html,
                    referrer,
                    referrer_policy,
                    assets,
                }));
            }
            1 => return Ok(Self::Tick(r.read_u64()?)),
            2 => Resize {
                width: r.read_u32()?,
                height: r.read_u32()?,
            },
            3 => Scroll {
                delta_x: finite(r.read_f32()?)?,
                delta_y: finite(r.read_f32()?)?,
            },
            4 => MouseMove {
                x: finite(r.read_f32()?)?,
                y: finite(r.read_f32()?)?,
            },
            5 | 6 => {
                let x = finite(r.read_f32()?)?;
                let y = finite(r.read_f32()?)?;
                let button = item(BUTTONS, r.read_u8()?)?;
                if tag == 5 {
                    MouseDown { x, y, button }
                } else {
                    MouseUp { x, y, button }
                }
            }
            7 => KeyDown {
                key: item(KEYS, r.read_u8()?)?,
                alt: r.read_bool()?,
            },
            8 => ModifiedKeyDown {
                key: item(KEYS, r.read_u8()?)?,
                shift: r.read_bool()?,
                control: r.read_bool()?,
            },
            9 => TextInput {
                ch: char::from_u32(r.read_u32()?)
                    .ok_or_else(|| corrupt_frame("invalid character"))?,
            },
            10 => FocusChanged {
                focused: r.read_bool()?,
            },
            11 => NavigateBack,
            12 => NavigateForward,
            13 => CloseRequested,
            _ => return Err(corrupt_frame("unknown WebView request")),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;
    use lumen_error::ScopedThreadLogDir;

    #[test]
    fn roundtrip_input_and_reject_malformed_fields() {
        use WindowEvent::*;
        let _logs = ScopedThreadLogDir::new_temp("view_codec");
        let limits = ResourceLimits::default();
        for event in [
            ModifiedKeyDown {
                key: KeyCode::Tab,
                shift: true,
                control: false,
            },
            TextInput { ch: '\u{1f680}' },
            MouseUp {
                x: 1.25,
                y: 2.5,
                button: MouseButton::Middle,
            },
            FocusChanged { focused: false },
        ] {
            let msg = HostToContent::View(ViewRequest::Event(event));
            let bytes = encode_host_to_content(&msg, &limits).unwrap();
            assert_eq!(decode_host_to_content(&bytes, &limits).unwrap(), msg);
        }
        for payload in [
            &[HTC_VIEW, 7, 255, 0][..],
            &[HTC_VIEW, 9, 255, 255, 255, 255],
            &[HTC_VIEW, 255],
            &[HTC_VIEW, 1],
            &[HTC_VIEW, 4, 0, 0, 128, 127, 0, 0, 0, 0],
        ] {
            let bytes = encode_frame(payload, &limits).unwrap();
            assert!(decode_host_to_content(&bytes, &limits).is_err());
        }
    }

    #[test]
    fn subresources_travel_one_per_frame_and_images_stay_encoded() {
        let _logs = ScopedThreadLogDir::new_temp("view_assets");
        let limits = ResourceLimits::default();
        for asset in [
            ViewAsset::Image(b"\x89PNG not decoded by the codec".to_vec()),
            ViewAsset::Script("run()".into()),
            ViewAsset::Font(vec![0, 1, 2]),
        ] {
            let msg = HostToContent::View(ViewRequest::Asset("a.bin".into(), asset));
            let bytes = encode_host_to_content(&msg, &limits).unwrap();
            assert_eq!(decode_host_to_content(&bytes, &limits).unwrap(), msg);
        }
        // Tag 3 carried decoded pixels; a content process no longer accepts it.
        let mut payload = vec![HTC_VIEW, 16, 1, 0, 0, 0, b'k', 3];
        payload.extend([1, 0, 0, 0, 1, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0]);
        let bytes = encode_frame(&payload, &limits).unwrap();
        assert!(decode_host_to_content(&bytes, &limits).is_err());
    }

    #[test]
    fn content_process_requests_and_host_answers_roundtrip_within_limits() {
        let _logs = ScopedThreadLogDir::new_temp("view_fetch");
        let limits = ResourceLimits::default();
        let request = ContentToHost::Fetch {
            request_id: 9,
            url: "https://a.test/data".into(),
            method: "POST".into(),
            headers: vec![("Content-Type".into(), "text/plain".into())],
            body: Some(b"payload".to_vec()),
            referrer: Some(FetchReferrer {
                url: "https://a.test/page".into(),
                policy: ReferrerPolicy::SameOrigin,
            }),
        };
        let bytes = encode_content_to_host(&request, &limits).unwrap();
        assert_eq!(decode_content_to_host(&bytes, &limits).unwrap(), request);
        for answer in [
            HostToContent::FetchResponse {
                request_id: 9,
                status: 404,
                final_url: "https://a.test/moved".into(),
                headers: vec![("x".into(), "y".into())],
                body: Vec::new(),
            },
            HostToContent::FetchFailed {
                request_id: 9,
                tier: ErrorTier::Medium,
                code: "FETCH_NETWORK_DENIED".into(),
            },
        ] {
            let bytes = encode_host_to_content(&answer, &limits).unwrap();
            assert_eq!(decode_host_to_content(&bytes, &limits).unwrap(), answer);
        }
        // Requests and answers stay within the HTTP limits.
        let small = ResourceLimits {
            max_http_headers: 1,
            max_http_body_bytes: 4,
            ..limits
        };
        let too_many = ContentToHost::Fetch {
            request_id: 1,
            url: "https://a.test/".into(),
            method: "GET".into(),
            headers: vec![("a".into(), "1".into()), ("b".into(), "2".into())],
            body: None,
            referrer: None,
        };
        assert!(encode_content_to_host(&too_many, &small).is_err());
        let too_long = HostToContent::FetchResponse {
            request_id: 1,
            status: 200,
            final_url: "https://a.test/".into(),
            headers: Vec::new(),
            body: vec![0; 5],
        };
        assert!(encode_host_to_content(&too_long, &small).is_err());
        let bytes = encode_host_to_content(&too_long, &limits).unwrap();
        assert!(decode_host_to_content(&bytes, &small).is_err());
    }

    #[test]
    fn referrers_and_their_policies_are_validated() {
        let _logs = ScopedThreadLogDir::new_temp("view_referrer");
        let limits = ResourceLimits::default();
        let document = |referrer: &str, referrer_policy| {
            HostToContent::View(ViewRequest::Document(ViewDocument {
                html: "<p>x</p>".into(),
                url: "https://a.test/".into(),
                referrer: referrer.into(),
                referrer_policy,
                width: 10,
                height: 10,
                assets: Vec::new(),
            }))
        };
        for msg in [
            document("https://b.test/", Some(ReferrerPolicy::NoReferrer)),
            document("", None),
        ] {
            let bytes = encode_host_to_content(&msg, &limits).unwrap();
            assert_eq!(decode_host_to_content(&bytes, &limits).unwrap(), msg);
        }
        // The policy stands before the four bytes of the asset count.
        let msg = document("", Some(ReferrerPolicy::NoReferrer));
        let mut bytes = encode_host_to_content(&msg, &limits).unwrap();
        let policy = bytes.len() - 5;
        bytes[policy] = 8;
        let err = decode_host_to_content(&bytes, &limits).unwrap_err();
        assert_eq!(err.code, "IPC_CORRUPT_FRAME");

        let request = |url: &str| ContentToHost::Fetch {
            request_id: 1,
            url: "https://a.test/".into(),
            method: "GET".into(),
            headers: Vec::new(),
            body: None,
            referrer: Some(FetchReferrer {
                url: url.into(),
                policy: ReferrerPolicy::Origin,
            }),
        };
        let mut bytes = encode_content_to_host(&request("https://a.test/p"), &limits).unwrap();
        let last = bytes.len() - 1;
        bytes[last] = 200;
        let err = decode_content_to_host(&bytes, &limits).unwrap_err();
        assert_eq!(err.code, "IPC_CORRUPT_FRAME");
        // A frame that ends before the policy it announces.
        let payload = decode_frame(&bytes, &limits).unwrap();
        let cut = encode_frame(&payload[..payload.len() - 1], &limits).unwrap();
        assert!(decode_content_to_host(&cut, &limits).is_err());

        let small = ResourceLimits {
            max_url_bytes: 20,
            ..limits
        };
        let long = "https://a.test/too-long-for-the-limit";
        assert!(encode_content_to_host(&request(long), &small).is_err());
        let bytes = encode_content_to_host(&request(long), &limits).unwrap();
        let err = decode_content_to_host(&bytes, &small).unwrap_err();
        assert_eq!(err.code, "URL_BYTES");
        assert!(encode_host_to_content(&document(long, None), &small).is_err());
        let bytes = encode_host_to_content(&document(long, None), &limits).unwrap();
        assert!(decode_host_to_content(&bytes, &small).is_err());

        let ack = ContentToHost::ViewAck {
            info: ViewInfo {
                navigate: "https://b.test/".into(),
                navigate_policy: ReferrerPolicy::UnsafeUrl,
                ..ViewInfo::default()
            },
            redraw: false,
            pointer: false,
        };
        let mut bytes = encode_content_to_host(&ack, &limits).unwrap();
        assert_eq!(decode_content_to_host(&bytes, &limits).unwrap(), ack);
        let last = bytes.len() - 1;
        bytes[last] = 9;
        assert!(decode_content_to_host(&bytes, &limits).is_err());
    }

    #[test]
    fn system_font_requests_carry_only_plain_file_names() {
        let _logs = ScopedThreadLogDir::new_temp("view_system_font");
        let limits = ResourceLimits::default();
        let request = ContentToHost::SystemFont {
            request_id: 3,
            name: "NotoEmoji[wght].ttf".into(),
        };
        let bytes = encode_content_to_host(&request, &limits).unwrap();
        assert_eq!(decode_content_to_host(&bytes, &limits).unwrap(), request);
        for answer in [
            HostToContent::SystemFontData {
                request_id: 3,
                bytes: Some(vec![1, 2, 3]),
            },
            HostToContent::SystemFontData {
                request_id: 4,
                bytes: None,
            },
        ] {
            let bytes = encode_host_to_content(&answer, &limits).unwrap();
            assert_eq!(decode_host_to_content(&bytes, &limits).unwrap(), answer);
        }
        let too_long = "a".repeat(super::super::MAX_SYSTEM_FONT_NAME_BYTES + 1);
        for name in [
            "../fonts/x.ttf",
            "C:\\Windows\\x.ttf",
            "/etc/passwd",
            ".hidden",
            "",
            &too_long,
        ] {
            let request = ContentToHost::SystemFont {
                request_id: 1,
                name: name.to_string(),
            };
            assert!(encode_content_to_host(&request, &limits).is_err(), "{name}");
        }
        // A frame that claims an unknown presence flag is corrupt.
        let mut bytes = encode_host_to_content(
            &HostToContent::SystemFontData {
                request_id: 5,
                bytes: None,
            },
            &limits,
        )
        .unwrap();
        let last = bytes.len() - 1;
        bytes[last] = 7;
        assert!(decode_host_to_content(&bytes, &limits).is_err());
    }

    #[test]
    fn image_data_view_frames_and_busy_signals_roundtrip() {
        let _logs = ScopedThreadLogDir::new_temp("view_images");
        let limits = ResourceLimits::default();
        for msg in [
            ContentToHost::ImageData {
                id: u64::MAX,
                width: 2,
                height: 1,
                pixels: vec![1; 8],
            },
            ContentToHost::ViewFrame(vec![7; 32]),
            ContentToHost::Busy,
        ] {
            let bytes = encode_content_to_host(&msg, &limits).unwrap();
            assert_eq!(decode_content_to_host(&bytes, &limits).unwrap(), msg);
        }
        // Pixels must match the dimensions, on both sides of the channel.
        let wrong = ContentToHost::ImageData {
            id: 1,
            width: 2,
            height: 2,
            pixels: vec![1; 8],
        };
        assert!(encode_content_to_host(&wrong, &limits).is_err());
        let frame = |height: u32| {
            let mut payload = vec![CTH_IMAGE_DATA];
            payload.extend(1u64.to_le_bytes());
            payload.extend(2u32.to_le_bytes());
            payload.extend(height.to_le_bytes());
            payload.extend(8u32.to_le_bytes());
            payload.extend([1; 8]);
            encode_frame(&payload, &limits).unwrap()
        };
        assert!(decode_content_to_host(&frame(1), &limits).is_ok());
        assert!(decode_content_to_host(&frame(2), &limits).is_err());
    }
}
