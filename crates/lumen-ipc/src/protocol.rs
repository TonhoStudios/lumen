#![forbid(unsafe_code)]

//! Typed IPC message definitions and bounded `LIPC` frame codec.

use lumen_display::DisplayList;
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};
use lumen_url::ReferrerPolicy;

const FRAME_MAGIC: [u8; 4] = *b"LIPC";
const FRAME_HEADER_BYTES: usize = 8;

mod webview;
pub use webview::{ViewAsset, ViewDocument, ViewInfo, ViewRequest};
const HTC_VIEW: u8 = 12;
const HTC_FETCH_RESPONSE: u8 = 13;
const HTC_FETCH_FAILED: u8 = 14;
const HTC_SYSTEM_FONT_DATA: u8 = 15;
/// The longest system font name a content process may ask for.
pub const MAX_SYSTEM_FONT_NAME_BYTES: usize = 64;
/// The largest system font a host sends.
pub const MAX_SYSTEM_FONT_BYTES: usize = 64 * 1024 * 1024;
const CTH_VIEW_ACK: u8 = 5;
const HTC_LOAD_DOCUMENT: u8 = 0;
const HTC_RESIZE: u8 = 1;
const HTC_SCROLL: u8 = 2;
const HTC_POINTER_EVENT: u8 = 3;
const HTC_SHUTDOWN: u8 = 4;
const HTC_NAVIGATE_BACK: u8 = 5;
const HTC_NAVIGATE_FORWARD: u8 = 6;
const HTC_KEY_INPUT: u8 = 7;
const HTC_TEXT_INPUT: u8 = 8;
const HTC_FOCUS_NODE: u8 = 9;
const HTC_PING_SANDBOX: u8 = 10;
const HTC_SIMULATE_CRASH: u8 = 11;

const CTH_FRAME_READY: u8 = 0;
const CTH_REQUEST_RESOURCE: u8 = 1;
const CTH_NAVIGATE: u8 = 2;
const CTH_ERROR_EVENT: u8 = 3;
const CTH_SANDBOX_STATUS: u8 = 4;
const CTH_IMAGE_DATA: u8 = 6;
const CTH_VIEW_FRAME: u8 = 7;
const CTH_BUSY: u8 = 8;
const CTH_FETCH: u8 = 9;
const CTH_SYSTEM_FONT: u8 = 10;

const HTN_FETCH: u8 = 0;
const HTN_CANCEL_FETCH: u8 = 1;
const HTN_FETCH_REQUEST: u8 = 2;

const NTH_RESPONSE_CHUNK: u8 = 0;
const NTH_RESPONSE_END: u8 = 1;
const NTH_FETCH_ERROR: u8 = 2;

/// Commands sent from the browser host process to an isolated content process.
#[derive(Debug, Clone, PartialEq)]
pub enum HostToContent {
    View(ViewRequest),
    LoadDocument {
        html: String,
        viewport_width: u32,
        viewport_height: u32,
    },
    Resize {
        width: u32,
        height: u32,
    },
    Scroll {
        delta_x: f32,
        delta_y: f32,
    },
    PointerEvent {
        x: f32,
        y: f32,
        pressed: bool,
    },
    Shutdown,
    NavigateBack,
    NavigateForward,
    KeyInput {
        key_code: u8,
        shift: bool,
        alt: bool,
    },
    TextInput {
        text: String,
    },
    FocusNode {
        node_id: Option<u32>,
    },
    PingSandbox,
    SimulateCrash,
    /// The answer to [`ContentToHost::Fetch`].
    FetchResponse {
        request_id: u64,
        status: u16,
        final_url: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    },
    /// [`ContentToHost::Fetch`] failed; `code` is the sanitized error code.
    FetchFailed {
        request_id: u64,
        tier: ErrorTier,
        code: String,
    },
    /// The answer to [`ContentToHost::SystemFont`]: the font file, or `None` when the host
    /// has no such font or does not share its fonts.
    SystemFontData {
        request_id: u64,
        bytes: Option<Vec<u8>>,
    },
}

/// Who makes a request, for its `Referer` header. The address is what the sender claims: a
/// host checks it against the document it gave the content process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchReferrer {
    pub url: String,
    pub policy: ReferrerPolicy,
}

/// Messages sent from a content process back to the browser host process.
#[derive(Debug, Clone, PartialEq)]
pub enum ContentToHost {
    ViewAck {
        info: ViewInfo,
        redraw: bool,
        pointer: bool,
    },
    FrameReady(DisplayList),
    /// Pixels of one image, sent once before the first [`ContentToHost::ViewFrame`] that draws
    /// it. `id` is the content digest frames refer to it by. The host keeps the pixels while
    /// frames still draw them.
    ImageData {
        id: u64,
        width: u32,
        height: u32,
        pixels: Vec<u8>,
    },
    /// A display list encoded with [`DisplayList::encode_binary_with_image_refs`]: its images
    /// refer to pixels sent earlier as [`ContentToHost::ImageData`].
    ViewFrame(Vec<u8>),
    /// The content process is still making progress on the current request.
    Busy,
    /// A network request the sandboxed content process asks the host to make for its page.
    /// The host answers with [`HostToContent::FetchResponse`] or
    /// [`HostToContent::FetchFailed`] carrying the same `request_id`.
    Fetch {
        request_id: u64,
        url: String,
        method: String,
        headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
        referrer: Option<FetchReferrer>,
    },
    /// A system fallback font, by file name, the content process needs to draw a character
    /// its page fonts lack. The host answers with [`HostToContent::SystemFontData`].
    SystemFont {
        request_id: u64,
        name: String,
    },
    RequestResource {
        url: String,
    },
    Navigate {
        url: String,
    },
    ErrorEvent {
        tier: ErrorTier,
        code: String,
        message: String,
    },
    SandboxStatus {
        pid: u32,
        sandboxed: bool,
        fs_blocked: bool,
        net_blocked: bool,
        gpu_blocked: bool,
        estimated_mem_bytes: u64,
    },
}

/// Requests sent from the browser host process to the network process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostToNet {
    Fetch {
        request_id: u64,
        url: String,
    },
    CancelFetch {
        request_id: u64,
    },
    FetchRequest {
        request_id: u64,
        url: String,
        method: String,
        headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
        referrer: Option<FetchReferrer>,
    },
}

/// Responses sent from the network process back to the browser host process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetToHost {
    ResponseChunk {
        request_id: u64,
        data: Vec<u8>,
    },
    ResponseEnd {
        request_id: u64,
        status: u16,
    },
    FetchError {
        request_id: u64,
        tier: ErrorTier,
        code: String,
        message: String,
    },
}

/// Wraps `payload` in a length-prefixed `LIPC` frame envelope while enforcing `max_ipc_frame_bytes`.
pub fn encode_frame(payload: &[u8], limits: &ResourceLimits) -> Result<Vec<u8>, LumenError> {
    let payload_len =
        u32::try_from(payload.len()).map_err(|_| frame_too_large(payload.len(), limits))?;
    let total_len = FRAME_HEADER_BYTES
        .checked_add(payload.len())
        .filter(|&total| total <= limits.max_ipc_frame_bytes)
        .ok_or_else(|| frame_too_large(FRAME_HEADER_BYTES.saturating_add(payload.len()), limits))?;

    let mut frame = Vec::with_capacity(total_len);
    frame.extend_from_slice(&FRAME_MAGIC);
    frame.extend_from_slice(&payload_len.to_le_bytes());
    frame.extend_from_slice(payload);
    Ok(frame)
}

/// Validates a `LIPC` frame envelope (magic, declared length, exact bounds, and `max_ipc_frame_bytes`)
/// and returns the inner payload slice.
pub fn decode_frame<'a>(frame: &'a [u8], limits: &ResourceLimits) -> Result<&'a [u8], LumenError> {
    if frame.len() > limits.max_ipc_frame_bytes {
        return Err(corrupt_frame(format!(
            "frame size {} exceeds limit {}",
            frame.len(),
            limits.max_ipc_frame_bytes
        )));
    }
    if frame.len() < FRAME_HEADER_BYTES {
        return Err(corrupt_frame("frame shorter than 8-byte LIPC header"));
    }
    if frame[0..4] != FRAME_MAGIC {
        return Err(corrupt_frame("invalid LIPC frame magic bytes"));
    }

    let declared_len = u32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]) as usize;
    let expected_total = FRAME_HEADER_BYTES.checked_add(declared_len);
    if expected_total != Some(frame.len()) {
        return Err(corrupt_frame(format!(
            "frame length mismatch: declared payload {declared_len}, total buffer {}",
            frame.len()
        )));
    }

    Ok(&frame[FRAME_HEADER_BYTES..])
}

/// Serializes a [`HostToContent`] message into a `LIPC` frame.
pub fn encode_host_to_content(
    msg: &HostToContent,
    limits: &ResourceLimits,
) -> Result<Vec<u8>, LumenError> {
    let mut writer = PayloadWriter::new(limits)?;
    match msg {
        HostToContent::LoadDocument {
            html,
            viewport_width,
            viewport_height,
        } => {
            writer.write_u8(HTC_LOAD_DOCUMENT)?;
            writer.write_str(html)?;
            writer.write_u32(*viewport_width)?;
            writer.write_u32(*viewport_height)?;
        }
        HostToContent::Resize { width, height } => {
            writer.write_u8(HTC_RESIZE)?;
            writer.write_u32(*width)?;
            writer.write_u32(*height)?;
        }
        HostToContent::Scroll { delta_x, delta_y } => {
            writer.write_u8(HTC_SCROLL)?;
            writer.write_f32(*delta_x)?;
            writer.write_f32(*delta_y)?;
        }
        HostToContent::PointerEvent { x, y, pressed } => {
            writer.write_u8(HTC_POINTER_EVENT)?;
            writer.write_f32(*x)?;
            writer.write_f32(*y)?;
            writer.write_bool(*pressed)?;
        }
        HostToContent::View(request) => {
            writer.write_u8(HTC_VIEW)?;
            request.encode(&mut writer, limits)?;
        }
        HostToContent::Shutdown => {
            writer.write_u8(HTC_SHUTDOWN)?;
        }
        HostToContent::NavigateBack => {
            writer.write_u8(HTC_NAVIGATE_BACK)?;
        }
        HostToContent::NavigateForward => {
            writer.write_u8(HTC_NAVIGATE_FORWARD)?;
        }
        HostToContent::KeyInput {
            key_code,
            shift,
            alt,
        } => {
            writer.write_u8(HTC_KEY_INPUT)?;
            writer.write_u8(*key_code)?;
            writer.write_bool(*shift)?;
            writer.write_bool(*alt)?;
        }
        HostToContent::TextInput { text } => {
            writer.write_u8(HTC_TEXT_INPUT)?;
            writer.write_str(text)?;
        }
        HostToContent::FocusNode { node_id } => {
            writer.write_u8(HTC_FOCUS_NODE)?;
            match node_id {
                Some(id) => {
                    writer.write_bool(true)?;
                    writer.write_u32(*id)?;
                }
                None => {
                    writer.write_bool(false)?;
                }
            }
        }
        HostToContent::PingSandbox => {
            writer.write_u8(HTC_PING_SANDBOX)?;
        }
        HostToContent::SimulateCrash => {
            writer.write_u8(HTC_SIMULATE_CRASH)?;
        }
        HostToContent::FetchResponse {
            request_id,
            status,
            final_url,
            headers,
            body,
        } => {
            check_ipc_limit(LimitKind::UrlBytes, final_url.len(), limits.max_url_bytes)?;
            writer.write_u8(HTC_FETCH_RESPONSE)?;
            writer.write_u64(*request_id)?;
            writer.write_u16(*status)?;
            writer.write_str(final_url)?;
            write_headers(&mut writer, headers, limits)?;
            write_body(&mut writer, body, limits)?;
        }
        HostToContent::FetchFailed {
            request_id,
            tier,
            code,
        } => {
            writer.write_u8(HTC_FETCH_FAILED)?;
            writer.write_u64(*request_id)?;
            writer.write_u8(encode_tier(*tier))?;
            writer.write_str(code)?;
        }
        HostToContent::SystemFontData { request_id, bytes } => {
            writer.write_u8(HTC_SYSTEM_FONT_DATA)?;
            writer.write_u64(*request_id)?;
            match bytes {
                Some(bytes) => {
                    check_system_font_bytes(bytes.len())?;
                    writer.write_u8(1)?;
                    writer.write_bytes_with_len(bytes)?;
                }
                None => writer.write_u8(0)?,
            }
        }
    }
    encode_frame(&writer.into_vec(), limits)
}

/// Deserializes a [`HostToContent`] message from a `LIPC` frame.
pub fn decode_host_to_content(
    frame: &[u8],
    limits: &ResourceLimits,
) -> Result<HostToContent, LumenError> {
    let payload = decode_frame(frame, limits)?;
    let mut reader = PayloadReader::new(payload);
    let msg = match reader.read_u8()? {
        HTC_LOAD_DOCUMENT => HostToContent::LoadDocument {
            html: reader.read_string()?,
            viewport_width: reader.read_u32()?,
            viewport_height: reader.read_u32()?,
        },
        HTC_RESIZE => HostToContent::Resize {
            width: reader.read_u32()?,
            height: reader.read_u32()?,
        },
        HTC_SCROLL => HostToContent::Scroll {
            delta_x: reader.read_f32()?,
            delta_y: reader.read_f32()?,
        },
        HTC_POINTER_EVENT => HostToContent::PointerEvent {
            x: reader.read_f32()?,
            y: reader.read_f32()?,
            pressed: reader.read_bool()?,
        },
        HTC_VIEW => HostToContent::View(ViewRequest::decode(&mut reader, limits)?),
        HTC_SHUTDOWN => HostToContent::Shutdown,
        HTC_NAVIGATE_BACK => HostToContent::NavigateBack,
        HTC_NAVIGATE_FORWARD => HostToContent::NavigateForward,
        HTC_KEY_INPUT => HostToContent::KeyInput {
            key_code: reader.read_u8()?,
            shift: reader.read_bool()?,
            alt: reader.read_bool()?,
        },
        HTC_TEXT_INPUT => HostToContent::TextInput {
            text: reader.read_string()?,
        },
        HTC_FOCUS_NODE => {
            let has_id = reader.read_bool()?;
            let node_id = if has_id {
                Some(reader.read_u32()?)
            } else {
                None
            };
            HostToContent::FocusNode { node_id }
        }
        HTC_PING_SANDBOX => HostToContent::PingSandbox,
        HTC_SIMULATE_CRASH => HostToContent::SimulateCrash,
        HTC_FETCH_RESPONSE => {
            let request_id = reader.read_u64()?;
            let status = reader.read_u16()?;
            let final_url = reader.read_string()?;
            check_ipc_limit(LimitKind::UrlBytes, final_url.len(), limits.max_url_bytes)?;
            HostToContent::FetchResponse {
                request_id,
                status,
                final_url,
                headers: read_headers(&mut reader, limits)?,
                body: read_body(&mut reader, limits)?,
            }
        }
        HTC_FETCH_FAILED => HostToContent::FetchFailed {
            request_id: reader.read_u64()?,
            tier: decode_tier(reader.read_u8()?)?,
            code: reader.read_string()?,
        },
        HTC_SYSTEM_FONT_DATA => {
            let request_id = reader.read_u64()?;
            let bytes = match reader.read_u8()? {
                0 => None,
                1 => {
                    let bytes = reader.read_bytes_with_len()?;
                    check_system_font_bytes(bytes.len())?;
                    Some(bytes.to_vec())
                }
                other => return Err(corrupt_frame(format!("system font flag {other}"))),
            };
            HostToContent::SystemFontData { request_id, bytes }
        }
        other => {
            return Err(corrupt_frame(format!("unknown HostToContent tag {other}")));
        }
    };
    reader.ensure_eof()?;
    Ok(msg)
}

/// Image pixels must be exactly `width * height` RGBA values within the image limits.
fn validate_image_payload(
    width: u32,
    height: u32,
    len: usize,
    limits: &ResourceLimits,
) -> Result<(), LumenError> {
    if limits.validate_image_dimensions(width, height).ok() == Some(len) {
        Ok(())
    } else {
        Err(corrupt_frame("image pixels do not match their dimensions"))
    }
}

/// Serializes a [`ContentToHost`] message into a `LIPC` frame.
pub fn encode_content_to_host(
    msg: &ContentToHost,
    limits: &ResourceLimits,
) -> Result<Vec<u8>, LumenError> {
    let mut writer = PayloadWriter::new(limits)?;
    match msg {
        ContentToHost::ViewAck {
            redraw,
            pointer,
            info,
        } => {
            writer.write_u8(CTH_VIEW_ACK)?;
            writer.write_bool(*redraw)?;
            writer.write_bool(*pointer)?;
            writer.write_str(&info.title)?;
            writer.write_str(&info.value)?;
            writer.write_str(&info.navigate)?;
            writer.write_u8(info.navigate_policy.code())?;
        }
        ContentToHost::FrameReady(list) => {
            let encoded_list = list.encode_binary(limits).map_err(|err| {
                if err.code == LimitKind::IpcFrameBytes.as_str() {
                    frame_too_large(limits.max_ipc_frame_bytes.saturating_add(1), limits)
                } else {
                    err
                }
            })?;
            writer.write_u8(CTH_FRAME_READY)?;
            writer.write_bytes_with_len(&encoded_list)?;
        }
        ContentToHost::ImageData {
            id,
            width,
            height,
            pixels,
        } => {
            validate_image_payload(*width, *height, pixels.len(), limits)?;
            writer.write_u8(CTH_IMAGE_DATA)?;
            writer.write_u64(*id)?;
            writer.write_u32(*width)?;
            writer.write_u32(*height)?;
            writer.write_bytes_with_len(pixels)?;
        }
        ContentToHost::ViewFrame(list) => {
            writer.write_u8(CTH_VIEW_FRAME)?;
            writer.write_bytes_with_len(list)?;
        }
        ContentToHost::Busy => writer.write_u8(CTH_BUSY)?,
        ContentToHost::Fetch {
            request_id,
            url,
            method,
            headers,
            body,
            referrer,
        } => {
            check_ipc_limit(LimitKind::UrlBytes, url.len(), limits.max_url_bytes)?;
            writer.write_u8(CTH_FETCH)?;
            writer.write_u64(*request_id)?;
            writer.write_str(url)?;
            writer.write_str(method)?;
            write_headers(&mut writer, headers, limits)?;
            write_optional_body(&mut writer, body.as_deref(), limits)?;
            write_referrer(&mut writer, referrer.as_ref(), limits)?;
        }
        ContentToHost::SystemFont { request_id, name } => {
            check_system_font_name(name)?;
            writer.write_u8(CTH_SYSTEM_FONT)?;
            writer.write_u64(*request_id)?;
            writer.write_str(name)?;
        }
        ContentToHost::RequestResource { url } => {
            writer.write_u8(CTH_REQUEST_RESOURCE)?;
            writer.write_str(url)?;
        }
        ContentToHost::Navigate { url } => {
            writer.write_u8(CTH_NAVIGATE)?;
            writer.write_str(url)?;
        }
        ContentToHost::ErrorEvent {
            tier,
            code,
            message,
        } => {
            writer.write_u8(CTH_ERROR_EVENT)?;
            writer.write_u8(encode_tier(*tier))?;
            writer.write_str(code)?;
            writer.write_str(message)?;
        }
        ContentToHost::SandboxStatus {
            pid,
            sandboxed,
            fs_blocked,
            net_blocked,
            gpu_blocked,
            estimated_mem_bytes,
        } => {
            writer.write_u8(CTH_SANDBOX_STATUS)?;
            writer.write_u32(*pid)?;
            writer.write_bool(*sandboxed)?;
            writer.write_bool(*fs_blocked)?;
            writer.write_bool(*net_blocked)?;
            writer.write_bool(*gpu_blocked)?;
            writer.write_u64(*estimated_mem_bytes)?;
        }
    }
    encode_frame(&writer.into_vec(), limits)
}

/// Deserializes a [`ContentToHost`] message from a `LIPC` frame.
pub fn decode_content_to_host(
    frame: &[u8],
    limits: &ResourceLimits,
) -> Result<ContentToHost, LumenError> {
    let payload = decode_frame(frame, limits)?;
    let mut reader = PayloadReader::new(payload);
    let msg = match reader.read_u8()? {
        CTH_VIEW_ACK => ContentToHost::ViewAck {
            redraw: reader.read_bool()?,
            pointer: reader.read_bool()?,
            info: ViewInfo {
                title: reader.read_string()?,
                value: reader.read_string()?,
                navigate: reader.read_string()?,
                navigate_policy: read_policy(&mut reader)?,
            },
        },
        CTH_FRAME_READY => {
            let list_bytes = reader.read_bytes_with_len()?;
            let list = DisplayList::decode_binary(list_bytes, limits).map_err(|err| {
                corrupt_frame(format!(
                    "invalid DisplayList in FrameReady: {}",
                    err.message
                ))
            })?;
            ContentToHost::FrameReady(list)
        }
        CTH_IMAGE_DATA => {
            let id = reader.read_u64()?;
            let width = reader.read_u32()?;
            let height = reader.read_u32()?;
            let pixels = reader.read_bytes_with_len()?;
            validate_image_payload(width, height, pixels.len(), limits)?;
            ContentToHost::ImageData {
                id,
                width,
                height,
                pixels: pixels.to_vec(),
            }
        }
        CTH_VIEW_FRAME => ContentToHost::ViewFrame(reader.read_bytes_with_len()?.to_vec()),
        CTH_BUSY => ContentToHost::Busy,
        CTH_FETCH => {
            let request_id = reader.read_u64()?;
            let url = reader.read_string()?;
            check_ipc_limit(LimitKind::UrlBytes, url.len(), limits.max_url_bytes)?;
            ContentToHost::Fetch {
                request_id,
                url,
                method: reader.read_string()?,
                headers: read_headers(&mut reader, limits)?,
                body: read_optional_body(&mut reader, limits)?,
                referrer: read_referrer(&mut reader, limits)?,
            }
        }
        CTH_SYSTEM_FONT => {
            let request_id = reader.read_u64()?;
            let name = reader.read_string()?;
            check_system_font_name(&name)?;
            ContentToHost::SystemFont { request_id, name }
        }
        CTH_REQUEST_RESOURCE => ContentToHost::RequestResource {
            url: reader.read_string()?,
        },
        CTH_NAVIGATE => ContentToHost::Navigate {
            url: reader.read_string()?,
        },
        CTH_ERROR_EVENT => ContentToHost::ErrorEvent {
            tier: decode_tier(reader.read_u8()?)?,
            code: reader.read_string()?,
            message: reader.read_string()?,
        },
        CTH_SANDBOX_STATUS => ContentToHost::SandboxStatus {
            pid: reader.read_u32()?,
            sandboxed: reader.read_bool()?,
            fs_blocked: reader.read_bool()?,
            net_blocked: reader.read_bool()?,
            gpu_blocked: reader.read_bool()?,
            estimated_mem_bytes: reader.read_u64()?,
        },
        other => {
            return Err(corrupt_frame(format!("unknown ContentToHost tag {other}")));
        }
    };
    reader.ensure_eof()?;
    Ok(msg)
}

/// Serializes a [`HostToNet`] message into a `LIPC` frame.
pub fn encode_host_to_net(msg: &HostToNet, limits: &ResourceLimits) -> Result<Vec<u8>, LumenError> {
    let mut writer = PayloadWriter::new(limits)?;
    match msg {
        HostToNet::Fetch { request_id, url } => {
            writer.write_u8(HTN_FETCH)?;
            writer.write_u64(*request_id)?;
            writer.write_str(url)?;
        }
        HostToNet::CancelFetch { request_id } => {
            writer.write_u8(HTN_CANCEL_FETCH)?;
            writer.write_u64(*request_id)?;
        }
        HostToNet::FetchRequest {
            request_id,
            url,
            method,
            headers,
            body,
            referrer,
        } => {
            check_ipc_limit(LimitKind::UrlBytes, url.len(), limits.max_url_bytes)?;
            writer.write_u8(HTN_FETCH_REQUEST)?;
            writer.write_u64(*request_id)?;
            writer.write_str(url)?;
            writer.write_str(method)?;
            write_headers(&mut writer, headers, limits)?;
            write_optional_body(&mut writer, body.as_deref(), limits)?;
            write_referrer(&mut writer, referrer.as_ref(), limits)?;
        }
    }
    encode_frame(&writer.into_vec(), limits)
}

/// Deserializes a [`HostToNet`] message from a `LIPC` frame.
pub fn decode_host_to_net(frame: &[u8], limits: &ResourceLimits) -> Result<HostToNet, LumenError> {
    let payload = decode_frame(frame, limits)?;
    let mut reader = PayloadReader::new(payload);
    let msg = match reader.read_u8()? {
        HTN_FETCH => HostToNet::Fetch {
            request_id: reader.read_u64()?,
            url: reader.read_string()?,
        },
        HTN_CANCEL_FETCH => HostToNet::CancelFetch {
            request_id: reader.read_u64()?,
        },
        HTN_FETCH_REQUEST => {
            let request_id = reader.read_u64()?;
            let url = reader.read_string()?;
            check_ipc_limit(LimitKind::UrlBytes, url.len(), limits.max_url_bytes)?;
            let method = reader.read_string()?;
            let headers = read_headers(&mut reader, limits)?;
            let body = read_optional_body(&mut reader, limits)?;
            let referrer = read_referrer(&mut reader, limits)?;
            HostToNet::FetchRequest {
                request_id,
                url,
                method,
                headers,
                body,
                referrer,
            }
        }
        other => {
            return Err(corrupt_frame(format!("unknown HostToNet tag {other}")));
        }
    };
    reader.ensure_eof()?;
    Ok(msg)
}

fn write_headers(
    writer: &mut PayloadWriter,
    headers: &[(String, String)],
    limits: &ResourceLimits,
) -> Result<(), LumenError> {
    check_ipc_limit(
        LimitKind::HttpHeaders,
        headers.len(),
        limits.max_http_headers,
    )?;
    let total: usize = headers.iter().map(|(n, v)| n.len() + v.len()).sum();
    check_ipc_limit(
        LimitKind::HttpHeaderBytes,
        total,
        limits.max_http_header_bytes,
    )?;
    let count = u32::try_from(headers.len()).map_err(|_| frame_too_large(usize::MAX, limits))?;
    writer.write_u32(count)?;
    for (name, value) in headers {
        writer.write_str(name)?;
        writer.write_str(value)?;
    }
    Ok(())
}

fn read_headers(
    reader: &mut PayloadReader<'_>,
    limits: &ResourceLimits,
) -> Result<Vec<(String, String)>, LumenError> {
    let count = reader.read_u32()? as usize;
    check_ipc_limit(LimitKind::HttpHeaders, count, limits.max_http_headers)?;
    let mut headers = Vec::with_capacity(count.min(256));
    let mut total = 0usize;
    for _ in 0..count {
        let name = reader.read_string()?;
        let value = reader.read_string()?;
        total = total.saturating_add(name.len()).saturating_add(value.len());
        check_ipc_limit(
            LimitKind::HttpHeaderBytes,
            total,
            limits.max_http_header_bytes,
        )?;
        headers.push((name, value));
    }
    Ok(headers)
}

fn write_referrer(
    writer: &mut PayloadWriter,
    referrer: Option<&FetchReferrer>,
    limits: &ResourceLimits,
) -> Result<(), LumenError> {
    writer.write_bool(referrer.is_some())?;
    if let Some(FetchReferrer { url, policy }) = referrer {
        check_ipc_limit(LimitKind::UrlBytes, url.len(), limits.max_url_bytes)?;
        writer.write_str(url)?;
        writer.write_u8(policy.code())?;
    }
    Ok(())
}

fn read_referrer(
    reader: &mut PayloadReader<'_>,
    limits: &ResourceLimits,
) -> Result<Option<FetchReferrer>, LumenError> {
    if !reader.read_bool()? {
        return Ok(None);
    }
    let url = reader.read_string()?;
    check_ipc_limit(LimitKind::UrlBytes, url.len(), limits.max_url_bytes)?;
    Ok(Some(FetchReferrer {
        url,
        policy: read_policy(reader)?,
    }))
}

fn read_policy(reader: &mut PayloadReader<'_>) -> Result<ReferrerPolicy, LumenError> {
    let code = reader.read_u8()?;
    ReferrerPolicy::from_code(code)
        .ok_or_else(|| corrupt_frame(format!("unknown referrer policy {code}")))
}

/// A system font name is a short file name: no folders, nothing but ASCII letters, digits
/// and `-_.[]`.
fn check_system_font_name(name: &str) -> Result<(), LumenError> {
    let valid = !name.is_empty()
        && name.len() <= MAX_SYSTEM_FONT_NAME_BYTES
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.[]".contains(&b));
    if valid {
        Ok(())
    } else {
        Err(corrupt_frame("invalid system font name"))
    }
}

fn check_system_font_bytes(len: usize) -> Result<(), LumenError> {
    if len <= MAX_SYSTEM_FONT_BYTES {
        Ok(())
    } else {
        Err(corrupt_frame(format!("system font of {len} bytes")))
    }
}

fn write_body(
    writer: &mut PayloadWriter,
    body: &[u8],
    limits: &ResourceLimits,
) -> Result<(), LumenError> {
    check_ipc_limit(
        LimitKind::HttpBodyBytes,
        body.len(),
        limits.max_http_body_bytes,
    )?;
    writer.write_bytes_with_len(body)
}

fn read_body(
    reader: &mut PayloadReader<'_>,
    limits: &ResourceLimits,
) -> Result<Vec<u8>, LumenError> {
    let body = reader.read_bytes_with_len()?;
    check_ipc_limit(
        LimitKind::HttpBodyBytes,
        body.len(),
        limits.max_http_body_bytes,
    )?;
    Ok(body.to_vec())
}

fn write_optional_body(
    writer: &mut PayloadWriter,
    body: Option<&[u8]>,
    limits: &ResourceLimits,
) -> Result<(), LumenError> {
    writer.write_bool(body.is_some())?;
    body.map_or(Ok(()), |body| write_body(writer, body, limits))
}

fn read_optional_body(
    reader: &mut PayloadReader<'_>,
    limits: &ResourceLimits,
) -> Result<Option<Vec<u8>>, LumenError> {
    if reader.read_bool()? {
        read_body(reader, limits).map(Some)
    } else {
        Ok(None)
    }
}

fn check_ipc_limit(kind: LimitKind, actual: usize, limit: usize) -> Result<(), LumenError> {
    check_limit(kind, actual, limit).map_err(|violation| {
        record(
            ErrorTier::High,
            Subsystem::Ipc,
            violation.kind.as_str(),
            violation.to_string(),
        )
    })
}

/// Serializes a [`NetToHost`] message into a `LIPC` frame.
pub fn encode_net_to_host(msg: &NetToHost, limits: &ResourceLimits) -> Result<Vec<u8>, LumenError> {
    let mut writer = PayloadWriter::new(limits)?;
    match msg {
        NetToHost::ResponseChunk { request_id, data } => {
            writer.write_u8(NTH_RESPONSE_CHUNK)?;
            writer.write_u64(*request_id)?;
            writer.write_bytes_with_len(data)?;
        }
        NetToHost::ResponseEnd { request_id, status } => {
            writer.write_u8(NTH_RESPONSE_END)?;
            writer.write_u64(*request_id)?;
            writer.write_u16(*status)?;
        }
        NetToHost::FetchError {
            request_id,
            tier,
            code,
            message,
        } => {
            writer.write_u8(NTH_FETCH_ERROR)?;
            writer.write_u64(*request_id)?;
            writer.write_u8(encode_tier(*tier))?;
            writer.write_str(code)?;
            writer.write_str(message)?;
        }
    }
    encode_frame(&writer.into_vec(), limits)
}

/// Deserializes a [`NetToHost`] message from a `LIPC` frame.
pub fn decode_net_to_host(frame: &[u8], limits: &ResourceLimits) -> Result<NetToHost, LumenError> {
    let payload = decode_frame(frame, limits)?;
    let mut reader = PayloadReader::new(payload);
    let msg = match reader.read_u8()? {
        NTH_RESPONSE_CHUNK => NetToHost::ResponseChunk {
            request_id: reader.read_u64()?,
            data: reader.read_bytes_with_len()?.to_vec(),
        },
        NTH_RESPONSE_END => NetToHost::ResponseEnd {
            request_id: reader.read_u64()?,
            status: reader.read_u16()?,
        },
        NTH_FETCH_ERROR => NetToHost::FetchError {
            request_id: reader.read_u64()?,
            tier: decode_tier(reader.read_u8()?)?,
            code: reader.read_string()?,
            message: reader.read_string()?,
        },
        other => {
            return Err(corrupt_frame(format!("unknown NetToHost tag {other}")));
        }
    };
    reader.ensure_eof()?;
    Ok(msg)
}

fn encode_tier(tier: ErrorTier) -> u8 {
    match tier {
        ErrorTier::Critical => 0,
        ErrorTier::High => 1,
        ErrorTier::Medium => 2,
        ErrorTier::Low => 3,
    }
}

fn decode_tier(raw: u8) -> Result<ErrorTier, LumenError> {
    match raw {
        0 => Ok(ErrorTier::Critical),
        1 => Ok(ErrorTier::High),
        2 => Ok(ErrorTier::Medium),
        3 => Ok(ErrorTier::Low),
        _ => Err(corrupt_frame(format!(
            "invalid ErrorTier discriminant {raw}"
        ))),
    }
}

fn frame_too_large(attempted: usize, limits: &ResourceLimits) -> LumenError {
    record(
        ErrorTier::High,
        Subsystem::Ipc,
        "IPC_FRAME_TOO_LARGE",
        format!(
            "IPC frame size {attempted} exceeds max_ipc_frame_bytes {}",
            limits.max_ipc_frame_bytes
        ),
    )
}

fn corrupt_frame(detail: impl AsRef<str>) -> LumenError {
    record(ErrorTier::High, Subsystem::Ipc, "IPC_CORRUPT_FRAME", detail)
}

struct PayloadWriter {
    buf: Vec<u8>,
    max_payload_bytes: usize,
    max_frame_bytes: usize,
}

impl PayloadWriter {
    fn new(limits: &ResourceLimits) -> Result<Self, LumenError> {
        let Some(max_payload_bytes) = limits.max_ipc_frame_bytes.checked_sub(FRAME_HEADER_BYTES)
        else {
            return Err(frame_too_large(FRAME_HEADER_BYTES, limits));
        };
        Ok(Self {
            buf: Vec::new(),
            max_payload_bytes,
            max_frame_bytes: limits.max_ipc_frame_bytes,
        })
    }

    fn ensure_capacity(&self, additional: usize) -> Result<(), LumenError> {
        let next = self.buf.len().checked_add(additional);
        match next {
            Some(len) if len <= self.max_payload_bytes => Ok(()),
            _ => {
                let attempted = FRAME_HEADER_BYTES
                    .saturating_add(self.buf.len())
                    .saturating_add(additional);
                Err(record(
                    ErrorTier::High,
                    Subsystem::Ipc,
                    "IPC_FRAME_TOO_LARGE",
                    format!(
                        "IPC frame size {attempted} exceeds max_ipc_frame_bytes {}",
                        self.max_frame_bytes
                    ),
                ))
            }
        }
    }

    fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), LumenError> {
        self.ensure_capacity(bytes.len())?;
        self.buf.extend_from_slice(bytes);
        Ok(())
    }

    fn write_u8(&mut self, v: u8) -> Result<(), LumenError> {
        self.ensure_capacity(1)?;
        self.buf.push(v);
        Ok(())
    }

    fn write_bool(&mut self, v: bool) -> Result<(), LumenError> {
        self.write_u8(u8::from(v))
    }

    fn write_u16(&mut self, v: u16) -> Result<(), LumenError> {
        self.write_bytes(&v.to_le_bytes())
    }

    fn write_u32(&mut self, v: u32) -> Result<(), LumenError> {
        self.write_bytes(&v.to_le_bytes())
    }

    fn write_u64(&mut self, v: u64) -> Result<(), LumenError> {
        self.write_bytes(&v.to_le_bytes())
    }

    fn write_f32(&mut self, v: f32) -> Result<(), LumenError> {
        self.write_bytes(&v.to_le_bytes())
    }

    fn write_bytes_with_len(&mut self, bytes: &[u8]) -> Result<(), LumenError> {
        let len = u32::try_from(bytes.len()).map_err(|_| {
            record(
                ErrorTier::High,
                Subsystem::Ipc,
                "IPC_FRAME_TOO_LARGE",
                "IPC field length overflows u32",
            )
        })?;
        let needed = 4usize.saturating_add(bytes.len());
        self.ensure_capacity(needed)?;
        self.buf.extend_from_slice(&len.to_le_bytes());
        self.buf.extend_from_slice(bytes);
        Ok(())
    }

    fn write_str(&mut self, s: &str) -> Result<(), LumenError> {
        self.write_bytes_with_len(s.as_bytes())
    }

    fn into_vec(self) -> Vec<u8> {
        self.buf
    }
}

struct PayloadReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> PayloadReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], LumenError> {
        let Some(end) = self.pos.checked_add(len) else {
            return Err(corrupt_frame("IPC payload offset overflow"));
        };
        let Some(slice) = self.data.get(self.pos..end) else {
            return Err(corrupt_frame("unexpected end of IPC payload"));
        };
        self.pos = end;
        Ok(slice)
    }

    fn read_array<const N: usize>(&mut self) -> Result<[u8; N], LumenError> {
        let slice = self.read_bytes(N)?;
        let mut arr = [0u8; N];
        arr.copy_from_slice(slice);
        Ok(arr)
    }

    fn read_u8(&mut self) -> Result<u8, LumenError> {
        Ok(self.read_array::<1>()?[0])
    }

    fn read_bool(&mut self) -> Result<bool, LumenError> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(corrupt_frame(format!("invalid boolean byte {other}"))),
        }
    }

    fn read_u16(&mut self) -> Result<u16, LumenError> {
        Ok(u16::from_le_bytes(self.read_array::<2>()?))
    }

    fn read_u32(&mut self) -> Result<u32, LumenError> {
        Ok(u32::from_le_bytes(self.read_array::<4>()?))
    }

    fn read_u64(&mut self) -> Result<u64, LumenError> {
        Ok(u64::from_le_bytes(self.read_array::<8>()?))
    }

    fn read_f32(&mut self) -> Result<f32, LumenError> {
        Ok(f32::from_le_bytes(self.read_array::<4>()?))
    }

    fn read_bytes_with_len(&mut self) -> Result<&'a [u8], LumenError> {
        let len = self.read_u32()? as usize;
        if len > self.remaining() {
            return Err(corrupt_frame(
                "IPC field byte length exceeds remaining payload",
            ));
        }
        self.read_bytes(len)
    }

    fn read_string(&mut self) -> Result<String, LumenError> {
        let bytes = self.read_bytes_with_len()?;
        let s = std::str::from_utf8(bytes)
            .map_err(|_| corrupt_frame("invalid UTF-8 sequence in IPC string"))?;
        Ok(s.to_string())
    }

    fn ensure_eof(&self) -> Result<(), LumenError> {
        if self.remaining() != 0 {
            return Err(corrupt_frame(format!(
                "trailing {} bytes in IPC payload",
                self.remaining()
            )));
        }
        Ok(())
    }
}
