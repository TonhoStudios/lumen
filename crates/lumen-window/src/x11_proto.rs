#![forbid(unsafe_code)]
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

//! Pure-Rust, zero-`unsafe` X11 wire-protocol parser, encoder, and event decoder.
//!
//! Kept platform-independent so all parsing, framing, and event-decoding logic
//! can be unit-tested on both Windows and Linux.

use crate::{KeyCode, MouseButton, WindowEvent};

pub(crate) const MIT_MAGIC_COOKIE_NAME: &[u8] = b"MIT-MAGIC-COOKIE-1";

pub(crate) const XA_ATOM: u32 = 4;
pub(crate) const XA_STRING: u32 = 31;
pub(crate) const XA_WM_NAME: u32 = 39;

pub(crate) const XC_HAND2: u16 = 60;

const FAMILY_LOCAL: u16 = 256;
const FAMILY_WILD: u16 = 65535;
const MAX_XAUTH_ENTRIES: usize = 4096;

const MOD1_MASK: u16 = 1 << 3;
/// Scroll step per mouse wheel notch in CSS/device pixels.
/// Positive `delta_y` moves the viewport downward; negative `delta_y` moves upward.
const SCROLL_STEP_PX: f32 = 40.0;

const XK_BACKSPACE: u32 = 0xFF08;
const XK_TAB: u32 = 0xFF09;
const XK_RETURN: u32 = 0xFF0D;
const XK_ESCAPE: u32 = 0xFF1B;
const XK_HOME: u32 = 0xFF50;
const XK_LEFT: u32 = 0xFF51;
const XK_UP: u32 = 0xFF52;
const XK_RIGHT: u32 = 0xFF53;
const XK_DOWN: u32 = 0xFF54;
const XK_PRIOR: u32 = 0xFF55;
const XK_NEXT: u32 = 0xFF56;
const XK_END: u32 = 0xFF57;
const XK_SPACE: u32 = 0x0020;

const XK_KP_ENTER: u32 = 0xFF8D;
const XK_KP_HOME: u32 = 0xFF95;
const XK_KP_LEFT: u32 = 0xFF96;
const XK_KP_UP: u32 = 0xFF97;
const XK_KP_RIGHT: u32 = 0xFF98;
const XK_KP_DOWN: u32 = 0xFF99;
const XK_KP_PRIOR: u32 = 0xFF9A;
const XK_KP_NEXT: u32 = 0xFF9B;
const XK_KP_END: u32 = 0xFF9C;

/// Parsed target Unix socket path, display number, and screen index from `DISPLAY`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DisplayAddress {
    pub socket_path: String,
    pub display_num: String,
    pub screen: usize,
}

/// Extracted server capabilities and root visual details from X11 connection setup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SetupInfo {
    pub resource_id_base: u32,
    pub resource_id_mask: u32,
    pub max_request_length: u16,
    pub min_keycode: u8,
    pub max_keycode: u8,
    pub root_window: u32,
    pub root_visual: u32,
    pub root_depth: u8,
    pub black_pixel: u32,
    pub supports_32bpp_for_root_depth: bool,
}

/// Outcome of decoding a 32-byte X11 server packet.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum DecodedX11Packet {
    Event(WindowEvent),
    DeadAccent(char),
    Expose {
        count: u16,
    },
    ProtocolError {
        error_code: u8,
        major_opcode: u8,
        minor_opcode: u16,
    },
    Ignored,
}

/// Keycode-to-keysym table obtained from `GetKeyboardMapping` (or evdev default in tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeyMap {
    min_keycode: u8,
    keysyms_per_keycode: u8,
    keysyms: Vec<u32>,
}

impl KeyMap {
    /// Builds a keymap from a `GetKeyboardMapping` reply payload (`u32` LE keysyms).
    pub(crate) fn from_x11_reply(min_keycode: u8, keysyms_per_keycode: u8, payload: &[u8]) -> Self {
        let count = payload.len() / 4;
        let mut keysyms = Vec::with_capacity(count);
        for chunk in payload.as_chunks::<4>().0 {
            keysyms.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
        }
        Self {
            min_keycode,
            keysyms_per_keycode,
            keysyms,
        }
    }

    /// Standard Linux evdev X11 keymap table used in unit tests and as fallback.
    pub(crate) fn evdev_default() -> Self {
        let mut entries = vec![0u32; 128];
        entries[9] = XK_ESCAPE;
        entries[22] = XK_BACKSPACE;
        entries[110] = XK_HOME;
        entries[111] = XK_UP;
        entries[112] = XK_PRIOR;
        entries[113] = XK_LEFT;
        entries[114] = XK_RIGHT;
        entries[115] = XK_END;
        entries[116] = XK_DOWN;
        entries[117] = XK_NEXT;
        Self {
            min_keycode: 0,
            keysyms_per_keycode: 1,
            keysyms: entries,
        }
    }

    /// Looks up the unshifted base X11 keysym for `keycode`.
    #[must_use]
    pub(crate) fn lookup(&self, keycode: u8, shifted: bool) -> u32 {
        if keycode < self.min_keycode || self.keysyms_per_keycode == 0 {
            return 0;
        }
        let offset = usize::from(keycode - self.min_keycode)
            .saturating_mul(usize::from(self.keysyms_per_keycode));
        let base = self.keysyms.get(offset).copied().unwrap_or(0);
        if shifted && self.keysyms_per_keycode >= 2 {
            if let Some(symbol) = self.keysyms.get(offset + 1).filter(|s| **s != 0) {
                return *symbol;
            }
        }
        if shifted {
            if let Some(ch) = keysym_to_printable_char(base) {
                return ch.to_uppercase().next().unwrap_or(ch) as u32;
            }
        }
        base
    }
}

/// Parses a `DISPLAY` string (such as `:0`, `:1.0`, `unix:0`, or `unix:/tmp/.X11-unix/X0`).
#[must_use]
pub(crate) fn parse_display(display: &str) -> Option<DisplayAddress> {
    if display.is_empty() {
        return None;
    }

    if let Some(after_unix) = display.strip_prefix("unix:") {
        if after_unix.starts_with('/') {
            return parse_socket_path(after_unix);
        }
        let spec = after_unix.strip_prefix(':').unwrap_or(after_unix);
        return parse_display_spec(spec);
    }

    if display.starts_with('/') {
        return parse_socket_path(display);
    }

    let (host, spec) = display.split_once(':')?;
    if !host.is_empty() && host != "localhost" && host != "127.0.0.1" {
        return None;
    }
    parse_display_spec(spec)
}

fn parse_socket_path(path: &str) -> Option<DisplayAddress> {
    if path.is_empty() || path.contains('\0') {
        return None;
    }
    let (socket_path, screen) = match path.rsplit_once('.') {
        Some((base, scr)) if !scr.is_empty() && scr.bytes().all(|b| b.is_ascii_digit()) => {
            if let Some(last_seg) = base.rsplit('/').next() {
                if last_seg.starts_with('X')
                    && last_seg[1..].bytes().all(|b| b.is_ascii_digit())
                    && last_seg.len() > 1
                {
                    let parsed_screen = scr.parse::<usize>().ok()?;
                    (base.to_string(), parsed_screen)
                } else {
                    (path.to_string(), 0)
                }
            } else {
                (path.to_string(), 0)
            }
        }
        _ => (path.to_string(), 0),
    };

    let display_num = socket_path
        .rsplit('/')
        .next()
        .and_then(|seg| seg.strip_prefix('X'))
        .filter(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or("0")
        .to_string();

    Some(DisplayAddress {
        socket_path,
        display_num,
        screen,
    })
}

fn parse_display_spec(spec: &str) -> Option<DisplayAddress> {
    if spec.is_empty() {
        return None;
    }
    let (disp_str, screen) = match spec.split_once('.') {
        Some((d, s)) => {
            if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            (d, s.parse::<usize>().ok()?)
        }
        None => (spec, 0),
    };

    if disp_str.is_empty() || !disp_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }

    Some(DisplayAddress {
        socket_path: format!("/tmp/.X11-unix/X{disp_str}"),
        display_num: disp_str.to_string(),
        screen,
    })
}

/// Extracts `MIT-MAGIC-COOKIE-1` from raw `.Xauthority` bytes for `display_num`,
/// preferring entries whose address matches `local_hostname` when provided.
#[must_use]
pub(crate) fn parse_xauthority_cookie(
    data: &[u8],
    display_num: &str,
    local_hostname: Option<&str>,
) -> Option<Vec<u8>> {
    let mut cursor = 0usize;
    let mut entries = 0usize;
    let mut fallback_exact_num: Option<Vec<u8>> = None;
    let mut fallback_local_or_wild: Option<Vec<u8>> = None;
    let mut fallback_empty_num: Option<Vec<u8>> = None;

    while cursor < data.len() && entries < MAX_XAUTH_ENTRIES {
        entries += 1;
        let family = read_be_u16(data, &mut cursor)?;
        let addr = read_be_counted_bytes(data, &mut cursor)?;
        let number = read_be_counted_bytes(data, &mut cursor)?;
        let name = read_be_counted_bytes(data, &mut cursor)?;
        let cookie = read_be_counted_bytes(data, &mut cursor)?;

        if name != MIT_MAGIC_COOKIE_NAME {
            continue;
        }

        if number == display_num.as_bytes() {
            if family == FAMILY_LOCAL {
                if let Some(host) = local_hostname {
                    if addr == host.as_bytes() {
                        return Some(cookie.to_vec());
                    }
                }
                if fallback_local_or_wild.is_none() {
                    fallback_local_or_wild = Some(cookie.to_vec());
                }
            } else if family == FAMILY_WILD {
                if fallback_local_or_wild.is_none() {
                    fallback_local_or_wild = Some(cookie.to_vec());
                }
            } else if fallback_exact_num.is_none() {
                fallback_exact_num = Some(cookie.to_vec());
            }
        } else if number.is_empty() && fallback_empty_num.is_none() {
            fallback_empty_num = Some(cookie.to_vec());
        }
    }

    fallback_local_or_wild
        .or(fallback_exact_num)
        .or(fallback_empty_num)
}

/// Encodes the initial X11 little-endian (`'l'`) connection setup handshake.
pub(crate) fn encode_setup_request(
    auth_name: &[u8],
    auth_data: &[u8],
) -> Result<Vec<u8>, &'static str> {
    let name_len = u16::try_from(auth_name.len()).map_err(|_| "X11_AUTH_NAME_TOO_LONG")?;
    let data_len = u16::try_from(auth_data.len()).map_err(|_| "X11_AUTH_DATA_TOO_LONG")?;

    let mut out = Vec::with_capacity(
        12 + auth_name.len() + pad4(auth_name.len()) + auth_data.len() + pad4(auth_data.len()),
    );
    out.push(b'l'); // Little-endian byte order
    out.push(0); // unused
    out.extend_from_slice(&11u16.to_le_bytes()); // major version 11
    out.extend_from_slice(&0u16.to_le_bytes()); // minor version 0
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // unused
    push_padded(&mut out, auth_name);
    push_padded(&mut out, auth_data);
    Ok(out)
}

/// Parses the X11 server setup response (`header` = first 8 bytes, `body` = remaining bytes).
pub(crate) fn parse_setup_reply(
    header: [u8; 8],
    body: &[u8],
    target_screen: usize,
) -> Result<SetupInfo, String> {
    match header[0] {
        0 => {
            let reason_len = usize::from(header[1]).min(body.len());
            let reason = String::from_utf8_lossy(&body[..reason_len]);
            Err(format!("X11 connection failed: {reason}"))
        }
        2 => Err("X11 server requested unsupported Authenticate step".to_string()),
        1 => parse_setup_success(body, target_screen),
        other => Err(format!("unexpected X11 setup reply status byte {other}")),
    }
}

fn parse_setup_success(body: &[u8], target_screen: usize) -> Result<SetupInfo, String> {
    if body.len() < 32 {
        return Err("truncated X11 setup success header".to_string());
    }

    let resource_id_base = read_le_u32(body, 4)?;
    let resource_id_mask = read_le_u32(body, 8)?;
    if resource_id_mask == 0 {
        return Err("X11 server returned zero resource_id_mask".to_string());
    }
    let vendor_len = usize::from(read_le_u16(body, 16)?);
    let max_request_length = read_le_u16(body, 18)?;
    let num_screens = usize::from(body[20]);
    let num_formats = usize::from(body[21]);
    let min_keycode = body[26];
    let max_keycode = body[27];

    if target_screen >= num_screens {
        return Err(format!(
            "requested X11 screen {target_screen} out of range (num_screens={num_screens})"
        ));
    }

    let mut offset = 32usize
        .checked_add(vendor_len)
        .and_then(|v| v.checked_add(pad4(vendor_len)))
        .ok_or_else(|| "X11 vendor length overflow".to_string())?;

    if offset > body.len() {
        return Err("truncated X11 vendor string".to_string());
    }

    let mut format_depths_32bpp = Vec::with_capacity(num_formats);
    for _ in 0..num_formats {
        let end = offset
            .checked_add(8)
            .ok_or_else(|| "X11 format table overflow".to_string())?;
        if end > body.len() {
            return Err("truncated X11 pixmap format list".to_string());
        }
        let depth = body[offset];
        let bpp = body[offset + 1];
        if bpp == 32 {
            format_depths_32bpp.push(depth);
        }
        offset = end;
    }

    for screen_idx in 0..=target_screen {
        let hdr_end = offset
            .checked_add(40)
            .ok_or_else(|| "X11 screen offset overflow".to_string())?;
        if hdr_end > body.len() {
            return Err("truncated X11 screen descriptor".to_string());
        }

        let root_window = read_le_u32(body, offset)?;
        let black_pixel = read_le_u32(body, offset + 12)?;
        let root_visual = read_le_u32(body, offset + 32)?;
        let root_depth = body[offset + 38];
        let allowed_depths_len = usize::from(body[offset + 39]);

        offset = hdr_end;
        for _ in 0..allowed_depths_len {
            let depth_hdr_end = offset
                .checked_add(8)
                .ok_or_else(|| "X11 depth header overflow".to_string())?;
            if depth_hdr_end > body.len() {
                return Err("truncated X11 depth descriptor".to_string());
            }
            let visuals_len = usize::from(read_le_u16(body, offset + 2)?);
            let visuals_bytes = visuals_len
                .checked_mul(24)
                .ok_or_else(|| "X11 visual table overflow".to_string())?;
            offset = depth_hdr_end
                .checked_add(visuals_bytes)
                .ok_or_else(|| "X11 visual list overflow".to_string())?;
            if offset > body.len() {
                return Err("truncated X11 visual list".to_string());
            }
        }

        if screen_idx == target_screen {
            let supports_32bpp_for_root_depth = format_depths_32bpp.contains(&root_depth);
            return Ok(SetupInfo {
                resource_id_base,
                resource_id_mask,
                max_request_length,
                min_keycode,
                max_keycode,
                root_window,
                root_visual,
                root_depth,
                black_pixel,
                supports_32bpp_for_root_depth,
            });
        }
    }

    Err("missing target X11 screen".to_string())
}

/// Allocates a client XID from `base`, `mask`, and sequential `counter`.
#[must_use]
pub(crate) fn allocate_xid(base: u32, mask: u32, counter: u32) -> Option<u32> {
    if mask == 0 {
        return None;
    }
    let shift = mask.trailing_zeros();
    let max_counter = mask >> shift;
    if counter > max_counter {
        return None;
    }
    let id_bits = (counter << shift) & mask;
    if (id_bits >> shift) != counter {
        return None;
    }
    Some(base | id_bits)
}

/// Encodes `InternAtom` (opcode 16).
pub(crate) fn encode_intern_atom(
    only_if_exists: bool,
    name: &str,
) -> Result<Vec<u8>, &'static str> {
    let name_bytes = name.as_bytes();
    let name_len = u16::try_from(name_bytes.len()).map_err(|_| "X11_ATOM_NAME_TOO_LONG")?;
    let padded_len = name_bytes.len() + pad4(name_bytes.len());
    let req_words = u16::try_from(2 + padded_len / 4).map_err(|_| "X11_ATOM_NAME_TOO_LONG")?;

    let mut out = Vec::with_capacity(8 + padded_len);
    out.push(16); // InternAtom
    out.push(u8::from(only_if_exists));
    out.extend_from_slice(&req_words.to_le_bytes());
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    push_padded(&mut out, name_bytes);
    Ok(out)
}

/// Encodes `GetKeyboardMapping` (opcode 101).
pub(crate) fn encode_get_keyboard_mapping(
    min_keycode: u8,
    max_keycode: u8,
) -> Result<Vec<u8>, &'static str> {
    if max_keycode < min_keycode {
        return Err("X11_INVALID_KEYCODE_RANGE");
    }
    let count = max_keycode - min_keycode + 1;
    let mut out = Vec::with_capacity(8);
    out.push(101); // GetKeyboardMapping
    out.push(0);
    out.extend_from_slice(&2u16.to_le_bytes());
    out.push(min_keycode);
    out.push(count);
    out.extend_from_slice(&0u16.to_le_bytes());
    Ok(out)
}

/// Encodes `CreateWindow` (opcode 1) with `CWBackPixel` and `CWEventMask`.
pub(crate) fn encode_create_window(
    wid: u32,
    parent: u32,
    depth: u8,
    visual: u32,
    width: u32,
    height: u32,
    black_pixel: u32,
) -> Result<Vec<u8>, &'static str> {
    let w16 = u16::try_from(width).map_err(|_| "X11_WINDOW_WIDTH_TOO_LARGE")?;
    let h16 = u16::try_from(height).map_err(|_| "X11_WINDOW_HEIGHT_TOO_LARGE")?;
    if w16 == 0 || h16 == 0 {
        return Err("X11_ZERO_WINDOW_DIMENSION");
    }

    // CWBackPixel (1 << 1) | CWEventMask (1 << 11)
    let value_mask: u32 = (1 << 1) | (1 << 11);
    // KeyPress | ButtonPress | ButtonRelease | PointerMotion | Exposure | StructureNotify
    let event_mask: u32 = (1 << 0) | (1 << 2) | (1 << 3) | (1 << 6) | (1 << 15) | (1 << 17);

    let mut out = Vec::with_capacity(40);
    out.push(1); // CreateWindow
    out.push(depth);
    out.extend_from_slice(&10u16.to_le_bytes()); // 8 fixed words + 2 value words
    out.extend_from_slice(&wid.to_le_bytes());
    out.extend_from_slice(&parent.to_le_bytes());
    out.extend_from_slice(&0i16.to_le_bytes()); // x
    out.extend_from_slice(&0i16.to_le_bytes()); // y
    out.extend_from_slice(&w16.to_le_bytes());
    out.extend_from_slice(&h16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // border_width
    out.extend_from_slice(&1u16.to_le_bytes()); // InputOutput
    out.extend_from_slice(&visual.to_le_bytes());
    out.extend_from_slice(&value_mask.to_le_bytes());
    out.extend_from_slice(&black_pixel.to_le_bytes());
    out.extend_from_slice(&event_mask.to_le_bytes());
    Ok(out)
}

/// Encodes `ChangeProperty` (opcode 18, Replace mode) with 8-bit format items.
pub(crate) fn encode_change_property_u8(
    window: u32,
    property: u32,
    prop_type: u32,
    data: &[u8],
) -> Result<Vec<u8>, &'static str> {
    let data_len = u32::try_from(data.len()).map_err(|_| "X11_PROPERTY_TOO_LARGE")?;
    let padded_len = data.len() + pad4(data.len());
    let req_words = u16::try_from(6 + padded_len / 4).map_err(|_| "X11_PROPERTY_TOO_LARGE")?;

    let mut out = Vec::with_capacity(24 + padded_len);
    out.push(18); // ChangeProperty
    out.push(0); // Replace
    out.extend_from_slice(&req_words.to_le_bytes());
    out.extend_from_slice(&window.to_le_bytes());
    out.extend_from_slice(&property.to_le_bytes());
    out.extend_from_slice(&prop_type.to_le_bytes());
    out.push(8); // format = 8
    out.extend_from_slice(&[0u8; 3]);
    out.extend_from_slice(&data_len.to_le_bytes());
    push_padded(&mut out, data);
    Ok(out)
}

/// Encodes `ChangeProperty` (opcode 18, Replace mode) with 32-bit format items.
pub(crate) fn encode_change_property_u32(
    window: u32,
    property: u32,
    prop_type: u32,
    values: &[u32],
) -> Result<Vec<u8>, &'static str> {
    let count = u32::try_from(values.len()).map_err(|_| "X11_PROPERTY_TOO_LARGE")?;
    let req_words = u16::try_from(6 + values.len()).map_err(|_| "X11_PROPERTY_TOO_LARGE")?;

    let mut out = Vec::with_capacity(24 + values.len() * 4);
    out.push(18); // ChangeProperty
    out.push(0); // Replace
    out.extend_from_slice(&req_words.to_le_bytes());
    out.extend_from_slice(&window.to_le_bytes());
    out.extend_from_slice(&property.to_le_bytes());
    out.extend_from_slice(&prop_type.to_le_bytes());
    out.push(32); // format = 32
    out.extend_from_slice(&[0u8; 3]);
    out.extend_from_slice(&count.to_le_bytes());
    for &val in values {
        out.extend_from_slice(&val.to_le_bytes());
    }
    Ok(out)
}

/// Encodes `CreateGC` (opcode 55) with `GCGraphicsExposures = 0`.
#[must_use]
pub(crate) fn encode_create_gc(gc: u32, drawable: u32) -> Vec<u8> {
    let value_mask: u32 = 1 << 16; // GCGraphicsExposures
    let mut out = Vec::with_capacity(20);
    out.push(55); // CreateGC
    out.push(0);
    out.extend_from_slice(&5u16.to_le_bytes());
    out.extend_from_slice(&gc.to_le_bytes());
    out.extend_from_slice(&drawable.to_le_bytes());
    out.extend_from_slice(&value_mask.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // graphics_exposures = False
    out
}

/// Encodes `OpenFont` (opcode 45).
pub(crate) fn encode_open_font(fid: u32, name: &str) -> Result<Vec<u8>, &'static str> {
    let bytes = name.as_bytes();
    let name_len = u16::try_from(bytes.len()).map_err(|_| "X11_FONT_NAME_TOO_LONG")?;
    let padded_len = bytes.len() + pad4(bytes.len());
    let req_words = u16::try_from(3 + padded_len / 4).map_err(|_| "X11_FONT_NAME_TOO_LONG")?;

    let mut out = Vec::with_capacity(12 + padded_len);
    out.push(45); // OpenFont
    out.push(0);
    out.extend_from_slice(&req_words.to_le_bytes());
    out.extend_from_slice(&fid.to_le_bytes());
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    push_padded(&mut out, bytes);
    Ok(out)
}

/// Encodes `CreateGlyphCursor` (opcode 94).
#[must_use]
pub(crate) fn encode_create_glyph_cursor(
    cid: u32,
    font: u32,
    source_char: u16,
    mask_char: u16,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(32);
    out.push(94); // CreateGlyphCursor
    out.push(0);
    out.extend_from_slice(&8u16.to_le_bytes());
    out.extend_from_slice(&cid.to_le_bytes());
    out.extend_from_slice(&font.to_le_bytes());
    out.extend_from_slice(&font.to_le_bytes());
    out.extend_from_slice(&source_char.to_le_bytes());
    out.extend_from_slice(&mask_char.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // fore R
    out.extend_from_slice(&0u16.to_le_bytes()); // fore G
    out.extend_from_slice(&0u16.to_le_bytes()); // fore B
    out.extend_from_slice(&u16::MAX.to_le_bytes()); // back R
    out.extend_from_slice(&u16::MAX.to_le_bytes()); // back G
    out.extend_from_slice(&u16::MAX.to_le_bytes()); // back B
    out
}

/// Encodes `ChangeWindowAttributes` (opcode 2) setting `CWCursor`.
#[must_use]
pub(crate) fn encode_change_window_cursor(window: u32, cursor: u32) -> Vec<u8> {
    let value_mask: u32 = 1 << 14; // CWCursor
    let mut out = Vec::with_capacity(16);
    out.push(2); // ChangeWindowAttributes
    out.push(0);
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&window.to_le_bytes());
    out.extend_from_slice(&value_mask.to_le_bytes());
    out.extend_from_slice(&cursor.to_le_bytes());
    out
}

/// Encodes `MapWindow` (opcode 8).
#[must_use]
pub(crate) fn encode_map_window(window: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    out.push(8); // MapWindow
    out.push(0);
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&window.to_le_bytes());
    out
}

/// Encodes `DestroyWindow` (opcode 4).
#[must_use]
pub(crate) fn encode_destroy_window(window: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    out.push(4); // DestroyWindow
    out.push(0);
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&window.to_le_bytes());
    out
}

/// Encodes `FreeGC` (opcode 60).
#[must_use]
pub(crate) fn encode_free_gc(gc: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    out.push(60); // FreeGC
    out.push(0);
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&gc.to_le_bytes());
    out
}

/// Error returned while slicing and sending an X11 `PutImage` sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PutImageError<E> {
    Protocol(&'static str),
    Emit(E),
}

/// Streams `PutImage` (opcode 72, `ZPixmap`) in horizontal row slices bounded by `max_request_length * 4`,
/// converting `RGBA8` pixels into `BGRX8` little-endian (`[b, g, r, 0]`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn for_each_put_image_slice<E, F>(
    window: u32,
    gc: u32,
    depth: u8,
    width: u32,
    height: u32,
    rgba_pixels: &[u8],
    max_request_length: u16,
    scratch: &mut Vec<u8>,
    mut emit: F,
) -> Result<(), PutImageError<E>>
where
    F: FnMut(&[u8]) -> Result<(), E>,
{
    if width == 0 || height == 0 {
        return Ok(());
    }
    let w16 =
        u16::try_from(width).map_err(|_| PutImageError::Protocol("X11_FRAMEBUFFER_TOO_WIDE"))?;
    let _h16 =
        u16::try_from(height).map_err(|_| PutImageError::Protocol("X11_FRAMEBUFFER_TOO_TALL"))?;
    if height > i16::MAX as u32 {
        return Err(PutImageError::Protocol("X11_FRAMEBUFFER_TOO_TALL"));
    }

    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or(PutImageError::Protocol("X11_FRAMEBUFFER_OVERFLOW"))?;
    let expected_bytes = row_bytes
        .checked_mul(height as usize)
        .ok_or(PutImageError::Protocol("X11_FRAMEBUFFER_OVERFLOW"))?;
    if rgba_pixels.len() != expected_bytes {
        return Err(PutImageError::Protocol("INVALID_FRAMEBUFFER_LENGTH"));
    }

    let max_req_bytes = usize::from(max_request_length.max(7)).saturating_mul(4);
    let max_payload_bytes = max_req_bytes.saturating_sub(24);
    if row_bytes > max_payload_bytes {
        return Err(PutImageError::Protocol("X11_ROW_EXCEEDS_MAX_REQUEST"));
    }

    let rows_per_slice = (max_payload_bytes / row_bytes).clamp(1, usize::from(u16::MAX));
    let max_slice_total = 24 + rows_per_slice * row_bytes;
    scratch.resize(max_slice_total, 0);

    let mut y_start = 0usize;
    while y_start < height as usize {
        let slice_rows = (height as usize - y_start).min(rows_per_slice);
        let payload_bytes = slice_rows * row_bytes;
        let total_bytes = 24 + payload_bytes;
        let req_words = u16::try_from(total_bytes / 4)
            .map_err(|_| PutImageError::Protocol("X11_REQUEST_OVERFLOW"))?;
        let slice_h16 = u16::try_from(slice_rows)
            .map_err(|_| PutImageError::Protocol("X11_FRAMEBUFFER_TOO_TALL"))?;
        let dst_y = i16::try_from(y_start)
            .map_err(|_| PutImageError::Protocol("X11_FRAMEBUFFER_TOO_TALL"))?;

        scratch[0] = 72; // PutImage
        scratch[1] = 2; // ZPixmap
        scratch[2..4].copy_from_slice(&req_words.to_le_bytes());
        scratch[4..8].copy_from_slice(&window.to_le_bytes());
        scratch[8..12].copy_from_slice(&gc.to_le_bytes());
        scratch[12..14].copy_from_slice(&w16.to_le_bytes());
        scratch[14..16].copy_from_slice(&slice_h16.to_le_bytes());
        scratch[16..18].copy_from_slice(&0i16.to_le_bytes());
        scratch[18..20].copy_from_slice(&dst_y.to_le_bytes());
        scratch[20] = 0; // left_pad
        scratch[21] = depth;
        scratch[22..24].copy_from_slice(&0u16.to_le_bytes());

        let src_start = y_start * row_bytes;
        let src_end = src_start + payload_bytes;
        crate::write_rgba_as_bgra(
            &rgba_pixels[src_start..src_end],
            &mut scratch[24..total_bytes],
            true,
        );

        emit(&scratch[..total_bytes]).map_err(PutImageError::Emit)?;
        y_start += slice_rows;
    }

    Ok(())
}

/// Computes the full byte length of an X11 server packet given its first 32 bytes.
/// Returns `None` if an extra-word length overflows.
#[must_use]
pub(crate) fn packet_total_len(first32: &[u8; 32]) -> Option<usize> {
    let raw_type = first32[0] & 0x7F;
    if first32[0] == 1 || raw_type == 35 {
        let extra_words = u32::from_le_bytes([first32[4], first32[5], first32[6], first32[7]]);
        (extra_words as usize)
            .checked_mul(4)
            .and_then(|extra| extra.checked_add(32))
    } else {
        Some(32)
    }
}

/// Decodes a 32-byte X11 event/error packet into [`DecodedX11Packet`].
#[must_use]
pub(crate) fn decode_x11_packet(
    pkt: &[u8; 32],
    keymap: &KeyMap,
    wm_protocols_atom: u32,
    wm_delete_window_atom: u32,
) -> DecodedX11Packet {
    if pkt[0] == 0 {
        return DecodedX11Packet::ProtocolError {
            error_code: pkt[1],
            major_opcode: pkt[10],
            minor_opcode: u16::from_le_bytes([pkt[8], pkt[9]]),
        };
    }
    if pkt[0] == 1 {
        return DecodedX11Packet::Ignored;
    }

    let event_code = pkt[0] & 0x7F;
    match event_code {
        // KeyPress
        2 => {
            let keycode = pkt[1];
            let state = u16::from_le_bytes([pkt[28], pkt[29]]);
            let alt = (state & MOD1_MASK) != 0;
            let keysym = keymap.lookup(keycode, state & 1 != 0);
            if !alt {
                let accent = match keysym {
                    0xfe50 => Some('`'),
                    0xfe51 => Some('´'),
                    0xfe52 => Some('^'),
                    0xfe53 => Some('~'),
                    0xfe57 => Some('¨'),
                    0xfe5b => Some('¸'),
                    _ => None,
                };
                if let Some(accent) = accent {
                    return DecodedX11Packet::DeadAccent(accent);
                }
            }
            match translate_keysym(keysym, alt) {
                Some(WindowEvent::KeyDown { key, alt: false }) if state & 5 != 0 => {
                    DecodedX11Packet::Event(WindowEvent::ModifiedKeyDown {
                        key,
                        shift: state & 1 != 0,
                        control: state & 4 != 0,
                    })
                }
                Some(WindowEvent::TextInput { .. }) if state & 4 != 0 => DecodedX11Packet::Ignored,
                Some(ev) => DecodedX11Packet::Event(ev),
                None => DecodedX11Packet::Ignored,
            }
        }
        // ButtonPress
        4 => {
            let button = pkt[1];
            let x = f32::from(i16::from_le_bytes([pkt[24], pkt[25]]));
            let y = f32::from(i16::from_le_bytes([pkt[26], pkt[27]]));
            match button {
                1 => DecodedX11Packet::Event(WindowEvent::MouseDown {
                    x,
                    y,
                    button: MouseButton::Left,
                }),
                2 => DecodedX11Packet::Event(WindowEvent::MouseDown {
                    x,
                    y,
                    button: MouseButton::Middle,
                }),
                3 => DecodedX11Packet::Event(WindowEvent::MouseDown {
                    x,
                    y,
                    button: MouseButton::Right,
                }),
                4 => DecodedX11Packet::Event(WindowEvent::Scroll {
                    delta_x: 0.0,
                    delta_y: -SCROLL_STEP_PX,
                }),
                5 => DecodedX11Packet::Event(WindowEvent::Scroll {
                    delta_x: 0.0,
                    delta_y: SCROLL_STEP_PX,
                }),
                6 => DecodedX11Packet::Event(WindowEvent::Scroll {
                    delta_x: -SCROLL_STEP_PX,
                    delta_y: 0.0,
                }),
                7 => DecodedX11Packet::Event(WindowEvent::Scroll {
                    delta_x: SCROLL_STEP_PX,
                    delta_y: 0.0,
                }),
                8 => DecodedX11Packet::Event(WindowEvent::NavigateBack),
                9 => DecodedX11Packet::Event(WindowEvent::NavigateForward),
                _ => DecodedX11Packet::Ignored,
            }
        }
        // ButtonRelease
        5 => {
            let button = pkt[1];
            let x = f32::from(i16::from_le_bytes([pkt[24], pkt[25]]));
            let y = f32::from(i16::from_le_bytes([pkt[26], pkt[27]]));
            match button {
                1 => DecodedX11Packet::Event(WindowEvent::MouseUp {
                    x,
                    y,
                    button: MouseButton::Left,
                }),
                2 => DecodedX11Packet::Event(WindowEvent::MouseUp {
                    x,
                    y,
                    button: MouseButton::Middle,
                }),
                3 => DecodedX11Packet::Event(WindowEvent::MouseUp {
                    x,
                    y,
                    button: MouseButton::Right,
                }),
                _ => DecodedX11Packet::Ignored,
            }
        }
        // MotionNotify
        6 => {
            let x = f32::from(i16::from_le_bytes([pkt[24], pkt[25]]));
            let y = f32::from(i16::from_le_bytes([pkt[26], pkt[27]]));
            DecodedX11Packet::Event(WindowEvent::MouseMove { x, y })
        }
        // Expose
        12 => {
            let count = u16::from_le_bytes([pkt[16], pkt[17]]);
            DecodedX11Packet::Expose { count }
        }
        // ConfigureNotify
        22 => {
            let width = u32::from(u16::from_le_bytes([pkt[20], pkt[21]]));
            let height = u32::from(u16::from_le_bytes([pkt[22], pkt[23]]));
            if width > 0 && height > 0 {
                DecodedX11Packet::Event(WindowEvent::Resize { width, height })
            } else {
                DecodedX11Packet::Ignored
            }
        }
        // FocusIn (9) / FocusOut (10)
        9 => DecodedX11Packet::Event(WindowEvent::FocusChanged { focused: true }),
        10 => DecodedX11Packet::Event(WindowEvent::FocusChanged { focused: false }),
        // ClientMessage
        33 => {
            let format = pkt[1];
            let msg_type = u32::from_le_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);
            let data0 = u32::from_le_bytes([pkt[12], pkt[13], pkt[14], pkt[15]]);
            if format == 32
                && wm_protocols_atom != 0
                && wm_delete_window_atom != 0
                && msg_type == wm_protocols_atom
                && data0 == wm_delete_window_atom
            {
                DecodedX11Packet::Event(WindowEvent::CloseRequested)
            } else {
                DecodedX11Packet::Ignored
            }
        }
        _ => DecodedX11Packet::Ignored,
    }
}

/// Decodes a 32-byte X11 packet into an optional [`WindowEvent`].
#[cfg(test)]
#[must_use]
pub(crate) fn decode_x11_event(
    pkt: &[u8; 32],
    keymap: &KeyMap,
    wm_protocols_atom: u32,
    wm_delete_window_atom: u32,
) -> Option<WindowEvent> {
    match decode_x11_packet(pkt, keymap, wm_protocols_atom, wm_delete_window_atom) {
        DecodedX11Packet::Event(ev) => Some(ev),
        _ => None,
    }
}

fn translate_keysym(keysym: u32, alt: bool) -> Option<WindowEvent> {
    match keysym {
        XK_UP | XK_KP_UP => Some(WindowEvent::KeyDown {
            key: KeyCode::Up,
            alt,
        }),
        XK_DOWN | XK_KP_DOWN => Some(WindowEvent::KeyDown {
            key: KeyCode::Down,
            alt,
        }),
        XK_LEFT | XK_KP_LEFT => {
            if alt {
                Some(WindowEvent::NavigateBack)
            } else {
                Some(WindowEvent::KeyDown {
                    key: KeyCode::Left,
                    alt: false,
                })
            }
        }
        XK_RIGHT | XK_KP_RIGHT => {
            if alt {
                Some(WindowEvent::NavigateForward)
            } else {
                Some(WindowEvent::KeyDown {
                    key: KeyCode::Right,
                    alt: false,
                })
            }
        }
        XK_PRIOR | XK_KP_PRIOR => Some(WindowEvent::KeyDown {
            key: KeyCode::PageUp,
            alt,
        }),
        XK_NEXT | XK_KP_NEXT => Some(WindowEvent::KeyDown {
            key: KeyCode::PageDown,
            alt,
        }),
        XK_HOME | XK_KP_HOME => Some(WindowEvent::KeyDown {
            key: KeyCode::Home,
            alt,
        }),
        XK_END | XK_KP_END => Some(WindowEvent::KeyDown {
            key: KeyCode::End,
            alt,
        }),
        0xffff => Some(WindowEvent::KeyDown {
            key: KeyCode::Delete,
            alt,
        }),
        XK_BACKSPACE => Some(WindowEvent::KeyDown {
            key: KeyCode::Backspace,
            alt,
        }),
        XK_TAB => Some(WindowEvent::KeyDown {
            key: KeyCode::Tab,
            alt,
        }),
        XK_RETURN | XK_KP_ENTER => Some(WindowEvent::KeyDown {
            key: KeyCode::Enter,
            alt,
        }),
        XK_SPACE => Some(WindowEvent::KeyDown {
            key: KeyCode::Space,
            alt,
        }),
        XK_ESCAPE => Some(WindowEvent::CloseRequested),
        other if !alt => keysym_to_printable_char(other).map(|ch| WindowEvent::TextInput { ch }),
        _ => None,
    }
}

fn keysym_to_printable_char(keysym: u32) -> Option<char> {
    if matches!(keysym, 0x0021..=0x007E | 0x00A0..=0x00FF) {
        char::from_u32(keysym)
    } else if (0x0100_0100..=0x0110_FFFF).contains(&keysym) {
        let cp = keysym - 0x0100_0000;
        let ch = char::from_u32(cp)?;
        (!ch.is_control()).then_some(ch)
    } else {
        None
    }
}

/// Compose the Latin dead keys used by Portuguese keyboards.
pub(crate) fn compose_latin(accent: char, base: char) -> Option<char> {
    if base == ' ' || base == accent {
        return Some(accent);
    }
    let (letters, combined) = match accent {
        '´' => ("aeiouyAEIOUY", "áéíóúýÁÉÍÓÚÝ"),
        '`' => ("aeiouAEIOU", "àèìòùÀÈÌÒÙ"),
        '^' => ("aeiouAEIOU", "âêîôûÂÊÎÔÛ"),
        '~' => ("aonAON", "ãõñÃÕÑ"),
        '¨' => ("aeiouyAEIOUY", "äëïöüÿÄËÏÖܟ"),
        '¸' => ("cC", "çÇ"),
        _ => return None,
    };
    letters
        .chars()
        .zip(combined.chars())
        .find_map(|(a, b)| (a == base).then_some(b))
}

const fn pad4(len: usize) -> usize {
    (4 - (len % 4)) % 4
}

fn push_padded(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(bytes);
    let pad = pad4(bytes.len());
    for _ in 0..pad {
        out.push(0);
    }
}

fn read_be_u16(data: &[u8], cursor: &mut usize) -> Option<u16> {
    let end = cursor.checked_add(2)?;
    let slice = data.get(*cursor..end)?;
    *cursor = end;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_be_counted_bytes<'a>(data: &'a [u8], cursor: &mut usize) -> Option<&'a [u8]> {
    let len = usize::from(read_be_u16(data, cursor)?);
    let end = cursor.checked_add(len)?;
    let slice = data.get(*cursor..end)?;
    *cursor = end;
    Some(slice)
}

fn read_le_u16(data: &[u8], offset: usize) -> Result<u16, String> {
    let end = offset
        .checked_add(2)
        .ok_or_else(|| "X11 u16 read overflow".to_string())?;
    let slice = data
        .get(offset..end)
        .ok_or_else(|| "truncated X11 u16 field".to_string())?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_le_u32(data: &[u8], offset: usize) -> Result<u32, String> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| "X11 u32 read overflow".to_string())?;
    let slice = data
        .get(offset..end)
        .ok_or_else(|| "truncated X11 u32 field".to_string())?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[cfg(test)]
mod tests {
    #[test]
    fn portuguese_dead_keys_and_shifted_symbols() {
        assert_eq!(super::compose_latin('~', 'a'), Some('ã'));
        assert_eq!(super::compose_latin('¸', 'C'), Some('Ç'));
        assert_eq!(super::compose_latin('~', ' '), Some('~'));
        assert_eq!(super::compose_latin('~', 'x'), None);
        let map = super::KeyMap::from_x11_reply(10, 2, &[0xe7, 0, 0, 0, 0xc7, 0, 0, 0]);
        assert_eq!(map.lookup(10, true), 0xc7);
    }

    use super::*;

    fn push_xauth_entry(
        buf: &mut Vec<u8>,
        family: u16,
        addr: &[u8],
        number: &[u8],
        name: &[u8],
        cookie: &[u8],
    ) {
        buf.extend_from_slice(&family.to_be_bytes());
        buf.extend_from_slice(&(addr.len() as u16).to_be_bytes());
        buf.extend_from_slice(addr);
        buf.extend_from_slice(&(number.len() as u16).to_be_bytes());
        buf.extend_from_slice(number);
        buf.extend_from_slice(&(name.len() as u16).to_be_bytes());
        buf.extend_from_slice(name);
        buf.extend_from_slice(&(cookie.len() as u16).to_be_bytes());
        buf.extend_from_slice(cookie);
    }

    #[test]
    fn parse_display_supports_standard_and_unix_forms() {
        assert_eq!(
            parse_display(":0"),
            Some(DisplayAddress {
                socket_path: "/tmp/.X11-unix/X0".to_string(),
                display_num: "0".to_string(),
                screen: 0,
            })
        );
        assert_eq!(
            parse_display(":1.2"),
            Some(DisplayAddress {
                socket_path: "/tmp/.X11-unix/X1".to_string(),
                display_num: "1".to_string(),
                screen: 2,
            })
        );
        assert_eq!(
            parse_display("unix:3.0"),
            Some(DisplayAddress {
                socket_path: "/tmp/.X11-unix/X3".to_string(),
                display_num: "3".to_string(),
                screen: 0,
            })
        );
        assert_eq!(
            parse_display("unix:/tmp/.X11-unix/X0"),
            Some(DisplayAddress {
                socket_path: "/tmp/.X11-unix/X0".to_string(),
                display_num: "0".to_string(),
                screen: 0,
            })
        );
        assert_eq!(
            parse_display("/run/user/1000/X1"),
            Some(DisplayAddress {
                socket_path: "/run/user/1000/X1".to_string(),
                display_num: "1".to_string(),
                screen: 0,
            })
        );

        assert_eq!(parse_display(""), None);
        assert_eq!(parse_display(":abc"), None);
        assert_eq!(parse_display(":0.xyz"), None);
        assert_eq!(parse_display("remotehost:0"), None);
    }

    #[test]
    fn parse_xauthority_cookie_selects_matching_display_and_rejects_malformed() {
        let mut raw = Vec::new();
        push_xauth_entry(
            &mut raw,
            FAMILY_LOCAL,
            b"other-host",
            b"1",
            b"MIT-MAGIC-COOKIE-1",
            &[0x11; 16],
        );
        push_xauth_entry(
            &mut raw,
            FAMILY_LOCAL,
            b"my-host",
            b"0",
            b"XDM-AUTHORIZATION-1",
            &[0x22; 16],
        );
        push_xauth_entry(
            &mut raw,
            FAMILY_LOCAL,
            b"stale-host",
            b"0",
            b"MIT-MAGIC-COOKIE-1",
            &[0x33; 16],
        );
        push_xauth_entry(
            &mut raw,
            FAMILY_LOCAL,
            b"my-host",
            b"0",
            b"MIT-MAGIC-COOKIE-1",
            &[0x44; 16],
        );

        assert_eq!(
            parse_xauthority_cookie(&raw, "0", Some("my-host")),
            Some(vec![0x44; 16])
        );
        assert_eq!(
            parse_xauthority_cookie(&raw, "1", None),
            Some(vec![0x11; 16])
        );
        assert_eq!(parse_xauthority_cookie(&raw, "9", None), None);

        // Truncated input must return None cleanly without panicking.
        assert_eq!(
            parse_xauthority_cookie(&[0x01, 0x00, 0x00], "0", None),
            None
        );
    }

    #[test]
    fn setup_request_and_reply_roundtrip_and_xid_allocation() {
        let req = encode_setup_request(MIT_MAGIC_COOKIE_NAME, &[0xAA; 16]).unwrap();
        assert_eq!(req[0], b'l');
        assert_eq!(u16::from_le_bytes([req[2], req[3]]), 11);
        assert_eq!(req.len() % 4, 0);

        // Build synthetic X11 Setup Success reply.
        let mut body = Vec::new();
        body.extend_from_slice(&120_000_000u32.to_le_bytes()); // release
        body.extend_from_slice(&0x0400_0000u32.to_le_bytes()); // resource_id_base
        body.extend_from_slice(&0x001F_FFFFu32.to_le_bytes()); // resource_id_mask
        body.extend_from_slice(&256u32.to_le_bytes()); // motion_buffer_size
        body.extend_from_slice(&4u16.to_le_bytes()); // vendor_len
        body.extend_from_slice(&65535u16.to_le_bytes()); // max_request_length
        body.push(1); // num_screens
        body.push(1); // num_formats
        body.push(0); // image_byte_order
        body.push(0); // bitmap_bit_order
        body.push(32); // scanline_unit
        body.push(32); // scanline_pad
        body.push(8); // min_keycode
        body.push(255); // max_keycode
        body.extend_from_slice(&[0; 4]);
        body.extend_from_slice(b"Xorg"); // vendor (4 bytes, 0 padding)

        // Format: depth=24, bpp=32, scanline_pad=32
        body.extend_from_slice(&[24, 32, 32, 0, 0, 0, 0, 0]);

        // Screen 0
        body.extend_from_slice(&0x0000_0100u32.to_le_bytes()); // root_window
        body.extend_from_slice(&0u32.to_le_bytes()); // default_colormap
        body.extend_from_slice(&0x00FF_FFFFu32.to_le_bytes()); // white_pixel
        body.extend_from_slice(&0x0000_0000u32.to_le_bytes()); // black_pixel
        body.extend_from_slice(&0u32.to_le_bytes()); // input_masks
        body.extend_from_slice(&1920u16.to_le_bytes());
        body.extend_from_slice(&1080u16.to_le_bytes());
        body.extend_from_slice(&500u16.to_le_bytes());
        body.extend_from_slice(&280u16.to_le_bytes());
        body.extend_from_slice(&1u16.to_le_bytes());
        body.extend_from_slice(&1u16.to_le_bytes());
        body.extend_from_slice(&0x0000_0021u32.to_le_bytes()); // root_visual
        body.push(0);
        body.push(0);
        body.push(24); // root_depth
        body.push(0); // allowed_depths_len

        let header = [1, 0, 11, 0, 0, 0, 0, 0];
        let info = parse_setup_reply(header, &body, 0).expect("parse setup");
        assert_eq!(info.resource_id_base, 0x0400_0000);
        assert_eq!(info.resource_id_mask, 0x001F_FFFF);
        assert_eq!(info.root_window, 0x0000_0100);
        assert_eq!(info.root_visual, 0x0000_0021);
        assert_eq!(info.root_depth, 24);
        assert!(info.supports_32bpp_for_root_depth);

        assert_eq!(
            allocate_xid(info.resource_id_base, info.resource_id_mask, 0),
            Some(0x0400_0000)
        );
        assert_eq!(
            allocate_xid(info.resource_id_base, info.resource_id_mask, 1),
            Some(0x0400_0001)
        );
        assert_eq!(allocate_xid(0x0400_0000, 0x0000_000C, 3), Some(0x0400_000C));
        assert_eq!(allocate_xid(0x0400_0000, 0x0000_000C, 4), None);
    }

    #[test]
    fn put_image_slices_respect_max_request_length_and_convert_rgba_to_bgrx() {
        // 4x5 RGBA8 image = 80 bytes (16 bytes per row).
        let width = 4u32;
        let height = 5u32;
        let mut rgba = Vec::new();
        for y in 0..height {
            for x in 0..width {
                rgba.extend_from_slice(&[(10 + x) as u8, (20 + y) as u8, 200, 255]);
            }
        }

        // max_request_length = 14 words = 56 bytes => max payload = 32 bytes => 2 rows per slice!
        let mut scratch = Vec::new();
        let mut slices: Vec<Vec<u8>> = Vec::new();
        for_each_put_image_slice::<(), _>(
            0x0100,
            0x0101,
            24,
            width,
            height,
            &rgba,
            14,
            &mut scratch,
            |pkt| {
                slices.push(pkt.to_vec());
                Ok(())
            },
        )
        .unwrap();

        assert_eq!(slices.len(), 3); // 2 + 2 + 1 rows
        for slice in &slices {
            assert!(slice.len() <= 14 * 4);
            assert_eq!(slice[0], 72);
            assert_eq!(slice[1], 2);
            let words = u16::from_le_bytes([slice[2], slice[3]]) as usize;
            assert_eq!(words * 4, slice.len());
        }

        assert_eq!(u16::from_le_bytes([slices[0][14], slices[0][15]]), 2);
        assert_eq!(i16::from_le_bytes([slices[0][18], slices[0][19]]), 0);
        // Pixel (0, 0): RGBA [10, 20, 200, 255] -> BGRX [200, 20, 10, 0]
        assert_eq!(&slices[0][24..28], &[200, 20, 10, 0]);

        assert_eq!(u16::from_le_bytes([slices[1][14], slices[1][15]]), 2);
        assert_eq!(i16::from_le_bytes([slices[1][18], slices[1][19]]), 2);

        assert_eq!(u16::from_le_bytes([slices[2][14], slices[2][15]]), 1);
        assert_eq!(i16::from_le_bytes([slices[2][18], slices[2][19]]), 4);
    }

    #[test]
    fn decode_x11_event_handles_keyboard_mouse_scroll_resize_and_delete_window() {
        let keymap = KeyMap::evdev_default();
        let wm_protocols = 300;
        let wm_delete = 301;

        // KeyPress Up (keycode 111) without Alt
        let mut pkt = [0u8; 32];
        pkt[0] = 2;
        pkt[1] = 111;
        assert_eq!(
            decode_x11_event(&pkt, &keymap, wm_protocols, wm_delete),
            Some(WindowEvent::KeyDown {
                key: KeyCode::Up,
                alt: false,
            })
        );

        // KeyPress Left (keycode 113) with Alt (Mod1Mask = 0x0008)
        pkt = [0u8; 32];
        pkt[0] = 2;
        pkt[1] = 113;
        pkt[28..30].copy_from_slice(&MOD1_MASK.to_le_bytes());
        assert_eq!(
            decode_x11_event(&pkt, &keymap, wm_protocols, wm_delete),
            Some(WindowEvent::NavigateBack)
        );

        // KeyPress Escape (keycode 9)
        pkt = [0u8; 32];
        pkt[0] = 2;
        pkt[1] = 9;
        assert_eq!(
            decode_x11_event(&pkt, &keymap, wm_protocols, wm_delete),
            Some(WindowEvent::CloseRequested)
        );

        // ButtonPress button 5 (scroll down -> positive delta_y)
        pkt = [0u8; 32];
        pkt[0] = 4;
        pkt[1] = 5;
        assert_eq!(
            decode_x11_event(&pkt, &keymap, wm_protocols, wm_delete),
            Some(WindowEvent::Scroll {
                delta_x: 0.0,
                delta_y: 40.0,
            })
        );

        // ButtonPress left button at (-12, 34)
        pkt = [0u8; 32];
        pkt[0] = 4;
        pkt[1] = 1;
        pkt[24..26].copy_from_slice(&(-12i16).to_le_bytes());
        pkt[26..28].copy_from_slice(&34i16.to_le_bytes());
        assert_eq!(
            decode_x11_event(&pkt, &keymap, wm_protocols, wm_delete),
            Some(WindowEvent::MouseDown {
                x: -12.0,
                y: 34.0,
                button: MouseButton::Left,
            })
        );

        // MotionNotify
        pkt[0] = 6;
        assert_eq!(
            decode_x11_event(&pkt, &keymap, wm_protocols, wm_delete),
            Some(WindowEvent::MouseMove { x: -12.0, y: 34.0 })
        );

        // ConfigureNotify 1024x768
        pkt = [0u8; 32];
        pkt[0] = 22;
        pkt[20..22].copy_from_slice(&1024u16.to_le_bytes());
        pkt[22..24].copy_from_slice(&768u16.to_le_bytes());
        assert_eq!(
            decode_x11_event(&pkt, &keymap, wm_protocols, wm_delete),
            Some(WindowEvent::Resize {
                width: 1024,
                height: 768,
            })
        );

        // FocusIn (9) & FocusOut (10)
        pkt = [0u8; 32];
        pkt[0] = 9;
        assert_eq!(
            decode_x11_event(&pkt, &keymap, wm_protocols, wm_delete),
            Some(WindowEvent::FocusChanged { focused: true })
        );
        pkt[0] = 10;
        assert_eq!(
            decode_x11_event(&pkt, &keymap, wm_protocols, wm_delete),
            Some(WindowEvent::FocusChanged { focused: false })
        );

        assert_eq!(
            translate_keysym(XK_TAB, false),
            Some(WindowEvent::KeyDown {
                key: KeyCode::Tab,
                alt: false
            })
        );
        assert_eq!(
            translate_keysym(XK_RETURN, false),
            Some(WindowEvent::KeyDown {
                key: KeyCode::Enter,
                alt: false
            })
        );
        assert_eq!(
            translate_keysym(XK_SPACE, false),
            Some(WindowEvent::KeyDown {
                key: KeyCode::Space,
                alt: false
            })
        );
        assert_eq!(
            translate_keysym(u32::from(b'a'), false),
            Some(WindowEvent::TextInput { ch: 'a' })
        );

        // ClientMessage WM_DELETE_WINDOW with SendEvent bit (0x80 | 33)
        pkt = [0u8; 32];
        pkt[0] = 33 | 0x80;
        pkt[1] = 32;
        pkt[8..12].copy_from_slice(&wm_protocols.to_le_bytes());
        pkt[12..16].copy_from_slice(&wm_delete.to_le_bytes());
        assert_eq!(
            decode_x11_event(&pkt, &keymap, wm_protocols, wm_delete),
            Some(WindowEvent::CloseRequested)
        );
    }

    #[test]
    fn decode_x11_packet_handles_scroll_side_buttons_expose_and_errors() {
        let keymap = KeyMap::evdev_default();
        let mut pkt = [0u8; 32];

        // Scroll up (button 4), left (button 6), right (button 7)
        pkt[0] = 4;
        pkt[1] = 4;
        assert_eq!(
            decode_x11_packet(&pkt, &keymap, 1, 2),
            DecodedX11Packet::Event(WindowEvent::Scroll {
                delta_x: 0.0,
                delta_y: -40.0,
            })
        );
        pkt[1] = 6;
        assert_eq!(
            decode_x11_packet(&pkt, &keymap, 1, 2),
            DecodedX11Packet::Event(WindowEvent::Scroll {
                delta_x: -40.0,
                delta_y: 0.0,
            })
        );
        pkt[1] = 7;
        assert_eq!(
            decode_x11_packet(&pkt, &keymap, 1, 2),
            DecodedX11Packet::Event(WindowEvent::Scroll {
                delta_x: 40.0,
                delta_y: 0.0,
            })
        );

        // Side buttons 8 (Back) and 9 (Forward)
        pkt[1] = 8;
        assert_eq!(
            decode_x11_packet(&pkt, &keymap, 1, 2),
            DecodedX11Packet::Event(WindowEvent::NavigateBack)
        );
        pkt[1] = 9;
        assert_eq!(
            decode_x11_packet(&pkt, &keymap, 1, 2),
            DecodedX11Packet::Event(WindowEvent::NavigateForward)
        );

        // ButtonRelease right button
        pkt[0] = 5;
        pkt[1] = 3;
        pkt[24..26].copy_from_slice(&15i16.to_le_bytes());
        pkt[26..28].copy_from_slice(&25i16.to_le_bytes());
        assert_eq!(
            decode_x11_packet(&pkt, &keymap, 1, 2),
            DecodedX11Packet::Event(WindowEvent::MouseUp {
                x: 15.0,
                y: 25.0,
                button: MouseButton::Right,
            })
        );

        // Expose count=0
        pkt = [0u8; 32];
        pkt[0] = 12;
        assert_eq!(
            decode_x11_packet(&pkt, &keymap, 1, 2),
            DecodedX11Packet::Expose { count: 0 }
        );

        // X11 Error packet
        pkt = [0u8; 32];
        pkt[0] = 0;
        pkt[1] = 2; // BadValue
        pkt[8..10].copy_from_slice(&0u16.to_le_bytes());
        pkt[10] = 72; // PutImage
        assert_eq!(
            decode_x11_packet(&pkt, &keymap, 1, 2),
            DecodedX11Packet::ProtocolError {
                error_code: 2,
                major_opcode: 72,
                minor_opcode: 0,
            }
        );

        // Variable-length Reply packet size calculation
        pkt = [0u8; 32];
        pkt[0] = 1;
        pkt[4..8].copy_from_slice(&5u32.to_le_bytes());
        assert_eq!(packet_total_len(&pkt), Some(32 + 20));
    }

    #[test]
    fn setup_reply_and_put_image_reject_malformed_and_oversized_inputs() {
        let failed = parse_setup_reply([0, 7, 11, 0, 0, 0, 2, 0], b"No auth!", 0).unwrap_err();
        assert!(failed.contains("No auth"));

        let auth = parse_setup_reply([2, 0, 11, 0, 0, 0, 0, 0], &[], 0).unwrap_err();
        assert!(auth.contains("Authenticate"));

        let trunc = parse_setup_reply([1, 0, 11, 0, 0, 0, 0, 0], &[0u8; 10], 0).unwrap_err();
        assert!(trunc.contains("truncated"));

        // Row wider than max_request_length * 4 - 24 must fail cleanly.
        let mut scratch = Vec::new();
        let err = for_each_put_image_slice::<(), _>(
            1,
            2,
            24,
            10,
            1,
            &[0u8; 40],
            10, // 40 bytes max total => 16 bytes max payload < 40-byte row
            &mut scratch,
            |_| Ok(()),
        )
        .unwrap_err();
        assert_eq!(err, PutImageError::Protocol("X11_ROW_EXCEEDS_MAX_REQUEST"));

        // Mismatched pixel buffer length must fail cleanly.
        let err_len = for_each_put_image_slice::<(), _>(
            1,
            2,
            24,
            4,
            4,
            &[0u8; 12],
            100,
            &mut scratch,
            |_| Ok(()),
        )
        .unwrap_err();
        assert_eq!(
            err_len,
            PutImageError::Protocol("INVALID_FRAMEBUFFER_LENGTH")
        );
    }
}
