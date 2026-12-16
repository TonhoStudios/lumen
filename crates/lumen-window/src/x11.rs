#![forbid(unsafe_code)]

//! Safe pure-Rust X11 wire-protocol window backend over `UnixStream` for Linux.

use std::env;
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::path::PathBuf;

use lumen_display::Framebuffer;
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::ResourceLimits;

use crate::x11_proto::{
    allocate_xid, decode_x11_packet, encode_change_property_u32, encode_change_property_u8,
    encode_change_window_cursor, encode_create_gc, encode_create_glyph_cursor,
    encode_create_window, encode_destroy_window, encode_free_gc, encode_get_keyboard_mapping,
    encode_intern_atom, encode_map_window, encode_open_font, encode_setup_request,
    for_each_put_image_slice, packet_total_len, parse_display, parse_setup_reply,
    parse_xauthority_cookie, DecodedX11Packet, KeyMap, PutImageError, SetupInfo,
    MIT_MAGIC_COOKIE_NAME, XA_ATOM, XA_STRING, XA_WM_NAME, XC_HAND2,
};
use crate::{validate_framebuffer, CursorIcon, WindowBackend, WindowConfig, WindowEvent};

const MAX_XAUTH_FILE_BYTES: u64 = 1024 * 1024;
const MAX_SETUP_REPLY_BYTES: usize = 4 * 1024 * 1024;
const MAX_X11_READ_BUF_BYTES: usize = 4 * 1024 * 1024;
const MAX_TITLE_BYTES: usize = 16_384;

/// Safe X11 window implementation communicating directly over a Unix domain socket.
pub(crate) struct X11Window {
    stream: UnixStream,
    limits: ResourceLimits,
    window: u32,
    gc: u32,
    pointer_cursor: u32,
    root_depth: u8,
    max_request_length: u16,
    wm_protocols_atom: u32,
    wm_delete_window_atom: u32,
    net_wm_name_atom: u32,
    utf8_string_atom: u32,
    keymap: KeyMap,
    pending_accent: Option<char>,
    width: u32,
    height: u32,
    open: bool,
    read_buf: Vec<u8>,
    put_image_scratch: Vec<u8>,
    last_rgba: Vec<u8>,
    last_fb_dims: (u32, u32),
}

impl X11Window {
    pub(crate) fn open(
        config: WindowConfig,
        placement: crate::Placement,
    ) -> Result<Self, LumenError> {
        let display_env = env::var("DISPLAY").map_err(|_| {
            record(
                ErrorTier::Critical,
                Subsystem::Window,
                "X11_NO_DISPLAY",
                "DISPLAY environment variable is not set",
            )
        })?;
        if display_env.is_empty() {
            return Err(record(
                ErrorTier::Critical,
                Subsystem::Window,
                "X11_NO_DISPLAY",
                "DISPLAY environment variable is empty",
            ));
        }

        let display = parse_display(&display_env).ok_or_else(|| {
            record(
                ErrorTier::Critical,
                Subsystem::Window,
                "X11_INVALID_DISPLAY",
                "unsupported or malformed X11 DISPLAY specification",
            )
        })?;

        let mut stream = connect_x11_socket(&display.socket_path)?;
        let cookie = load_xauthority_cookie(&display.display_num);

        let setup_req = match cookie.as_deref() {
            Some(c) => encode_setup_request(MIT_MAGIC_COOKIE_NAME, c),
            None => encode_setup_request(&[], &[]),
        }
        .map_err(|code| {
            record(
                ErrorTier::Critical,
                Subsystem::Window,
                code,
                "failed to encode X11 connection setup request",
            )
        })?;

        write_all_critical(&mut stream, &setup_req, "X11_HANDSHAKE_WRITE_FAILED")?;

        let mut hdr = [0u8; 8];
        read_exact_critical(&mut stream, &mut hdr, "X11_HANDSHAKE_READ_FAILED")?;

        let additional_words = usize::from(u16::from_le_bytes([hdr[6], hdr[7]]));
        let additional_bytes = additional_words.checked_mul(4).ok_or_else(|| {
            record(
                ErrorTier::Critical,
                Subsystem::Window,
                "X11_SETUP_OVERFLOW",
                "X11 setup reply length overflow",
            )
        })?;
        if additional_bytes > MAX_SETUP_REPLY_BYTES {
            return Err(record(
                ErrorTier::Critical,
                Subsystem::Window,
                "X11_SETUP_TOO_LARGE",
                "X11 setup reply exceeded safety limit",
            ));
        }

        let mut body = vec![0u8; additional_bytes];
        if !body.is_empty() {
            read_exact_critical(&mut stream, &mut body, "X11_HANDSHAKE_READ_FAILED")?;
        }

        let setup = parse_setup_reply(hdr, &body, display.screen).map_err(|msg| {
            record(
                ErrorTier::Critical,
                Subsystem::Window,
                "X11_SETUP_REJECTED",
                msg,
            )
        })?;

        if !setup.supports_32bpp_for_root_depth {
            return Err(record(
                ErrorTier::Critical,
                Subsystem::Window,
                "X11_UNSUPPORTED_PIXEL_FORMAT",
                "X11 root depth does not support 32-bpp ZPixmap layout",
            ));
        }

        let mut next_xid = 0u32;
        let window = alloc_xid(&setup, &mut next_xid)?;
        let gc = alloc_xid(&setup, &mut next_xid)?;
        let cursor_font = alloc_xid(&setup, &mut next_xid)?;
        let pointer_cursor = alloc_xid(&setup, &mut next_xid)?;

        let parent = if placement.parent == 0 {
            setup.root_window
        } else {
            u32::try_from(placement.parent).map_err(|_| {
                record(
                    ErrorTier::Medium,
                    Subsystem::Window,
                    "X11_PARENT",
                    "invalid XID",
                )
            })?
        };
        let mut create_win = encode_create_window(
            window,
            parent,
            setup.root_depth,
            setup.root_visual,
            config.width,
            config.height,
            setup.black_pixel,
        )
        .map_err(|code| {
            record(
                ErrorTier::Critical,
                Subsystem::Window,
                code,
                "invalid X11 window geometry",
            )
        })?;
        create_win[12..14].copy_from_slice(&placement.x.to_le_bytes());
        create_win[14..16].copy_from_slice(&placement.y.to_le_bytes());
        if placement.frameless && placement.parent == 0 {
            // Include CWOverrideRedirect before CWEventMask.
            create_win[2..4].copy_from_slice(&11u16.to_le_bytes());
            create_win[29] |= 1 << 1;
            create_win.splice(36..36, 1u32.to_le_bytes());
        }
        write_all_critical(&mut stream, &create_win, "X11_CREATE_WINDOW_FAILED")?;

        let create_gc = encode_create_gc(gc, window);
        write_all_critical(&mut stream, &create_gc, "X11_CREATE_GC_FAILED")?;

        let open_font = encode_open_font(cursor_font, "cursor").map_err(|code| {
            record(
                ErrorTier::Critical,
                Subsystem::Window,
                code,
                "failed to encode cursor font request",
            )
        })?;
        write_all_critical(&mut stream, &open_font, "X11_CURSOR_INIT_FAILED")?;
        let create_cursor =
            encode_create_glyph_cursor(pointer_cursor, cursor_font, XC_HAND2, XC_HAND2 + 1);
        write_all_critical(&mut stream, &create_cursor, "X11_CURSOR_INIT_FAILED")?;

        let mut read_buf = Vec::new();
        let wm_protocols_atom = intern_atom_sync(&mut stream, &mut read_buf, "WM_PROTOCOLS")?;
        let wm_delete_window_atom =
            intern_atom_sync(&mut stream, &mut read_buf, "WM_DELETE_WINDOW")?;
        let net_wm_name_atom = intern_atom_sync(&mut stream, &mut read_buf, "_NET_WM_NAME")?;
        let utf8_string_atom = intern_atom_sync(&mut stream, &mut read_buf, "UTF8_STRING")?;

        let keymap = query_keymap(&mut stream, &mut read_buf, &setup)?;

        if wm_protocols_atom != 0 && wm_delete_window_atom != 0 {
            let prop = encode_change_property_u32(
                window,
                wm_protocols_atom,
                XA_ATOM,
                &[wm_delete_window_atom],
            )
            .map_err(|code| {
                record(
                    ErrorTier::Critical,
                    Subsystem::Window,
                    code,
                    "failed to encode WM_PROTOCOLS property",
                )
            })?;
            write_all_critical(&mut stream, &prop, "X11_SET_PROTOCOLS_FAILED")?;
        }

        let mut win = Self {
            stream,
            limits: config.limits,
            window,
            gc,
            pointer_cursor,
            root_depth: setup.root_depth,
            max_request_length: setup.max_request_length,
            wm_protocols_atom,
            wm_delete_window_atom,
            net_wm_name_atom,
            utf8_string_atom,
            keymap,
            pending_accent: None,
            width: config.width,
            height: config.height,
            open: true,
            read_buf,
            put_image_scratch: Vec::new(),
            last_rgba: Vec::new(),
            last_fb_dims: (0, 0),
        };

        win.set_title_internal(&config.title, ErrorTier::Critical)?;

        let map_req = encode_map_window(window);
        write_all_critical(&mut win.stream, &map_req, "X11_MAP_WINDOW_FAILED")?;
        win.stream.flush().map_err(|err| {
            record(
                ErrorTier::Critical,
                Subsystem::Window,
                "X11_FLUSH_FAILED",
                format!("failed flushing X11 setup commands: {err}"),
            )
        })?;

        Ok(win)
    }

    fn set_title_internal(&mut self, title: &str, tier: ErrorTier) -> Result<(), LumenError> {
        let clamped = clamp_utf8_bytes(title, MAX_TITLE_BYTES);
        let legacy_bytes: Vec<u8> = clamped
            .bytes()
            .map(|b| if b.is_ascii() && b != 0 { b } else { b'?' })
            .collect();
        let legacy_req =
            encode_change_property_u8(self.window, XA_WM_NAME, XA_STRING, &legacy_bytes)
                .map_err(|code| record(tier, Subsystem::Window, code, "failed encoding WM_NAME"))?;
        self.write_request(&legacy_req, tier, "X11_SET_TITLE_FAILED")?;

        if self.net_wm_name_atom != 0 && self.utf8_string_atom != 0 {
            let utf8_req = encode_change_property_u8(
                self.window,
                self.net_wm_name_atom,
                self.utf8_string_atom,
                clamped.as_bytes(),
            )
            .map_err(|code| {
                record(
                    tier,
                    Subsystem::Window,
                    code,
                    "failed encoding _NET_WM_NAME",
                )
            })?;
            self.write_request(&utf8_req, tier, "X11_SET_TITLE_FAILED")?;
        }
        Ok(())
    }

    fn write_request(
        &mut self,
        bytes: &[u8],
        tier: ErrorTier,
        code: &'static str,
    ) -> Result<(), LumenError> {
        self.stream.write_all(bytes).map_err(|err| {
            record(
                tier,
                Subsystem::Window,
                code,
                format!("X11 socket write failed: {err}"),
            )
        })
    }

    fn blit_rgba_slices(
        &mut self,
        width: u32,
        height: u32,
        rgba_pixels: &[u8],
    ) -> Result<(), LumenError> {
        let window = self.window;
        let gc = self.gc;
        let depth = self.root_depth;
        let max_req_len = self.max_request_length;
        let stream = &mut self.stream;
        let scratch = &mut self.put_image_scratch;

        for_each_put_image_slice(
            window,
            gc,
            depth,
            width,
            height,
            rgba_pixels,
            max_req_len,
            scratch,
            |slice| {
                stream.write_all(slice).map_err(|err| {
                    record(
                        ErrorTier::High,
                        Subsystem::Window,
                        "X11_PUT_IMAGE_FAILED",
                        format!("failed sending X11 PutImage slice: {err}"),
                    )
                })
            },
        )
        .map_err(|err| match err {
            PutImageError::Protocol(code) => record(
                ErrorTier::High,
                Subsystem::Window,
                code,
                "failed encoding X11 PutImage slice",
            ),
            PutImageError::Emit(e) => e,
        })?;

        self.stream.flush().map_err(|err| {
            record(
                ErrorTier::High,
                Subsystem::Window,
                "X11_FLUSH_FAILED",
                format!("failed flushing X11 frame: {err}"),
            )
        })?;
        Ok(())
    }
}

impl WindowBackend for X11Window {
    fn poll_events(&mut self) -> Result<Vec<WindowEvent>, LumenError> {
        if !self.open {
            return Ok(Vec::new());
        }

        self.stream.set_nonblocking(true).map_err(|err| {
            record(
                ErrorTier::High,
                Subsystem::Window,
                "X11_NONBLOCKING_FAILED",
                format!("failed enabling nonblocking X11 reads: {err}"),
            )
        })?;

        let mut tmp = [0u8; 4096];
        let mut read_err: Option<LumenError> = None;
        loop {
            match self.stream.read(&mut tmp) {
                Ok(0) => {
                    self.open = false;
                    break;
                }
                Ok(n) => {
                    if self.read_buf.len().saturating_add(n) > MAX_X11_READ_BUF_BYTES {
                        read_err = Some(record(
                            ErrorTier::High,
                            Subsystem::Window,
                            "X11_READ_BUFFER_OVERFLOW",
                            "X11 incoming event buffer exceeded safety limit",
                        ));
                        self.open = false;
                        break;
                    }
                    self.read_buf.extend_from_slice(&tmp[..n]);
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(err) => {
                    read_err = Some(record(
                        ErrorTier::High,
                        Subsystem::Window,
                        "X11_READ_FAILED",
                        format!("failed reading X11 socket: {err}"),
                    ));
                    self.open = false;
                    break;
                }
            }
        }

        let restore_res = self.stream.set_nonblocking(false);
        if let (None, Err(err)) = (&read_err, restore_res) {
            read_err = Some(record(
                ErrorTier::High,
                Subsystem::Window,
                "X11_NONBLOCKING_FAILED",
                format!("failed restoring blocking X11 mode: {err}"),
            ));
        }

        if let Some(err) = read_err {
            return Err(err);
        }

        let mut events = Vec::new();
        let mut cursor = 0usize;
        let mut should_repaint_on_expose = false;

        while self.read_buf.len().saturating_sub(cursor) >= 32 {
            let mut hdr = [0u8; 32];
            hdr.copy_from_slice(&self.read_buf[cursor..cursor + 32]);

            let Some(total_len) = packet_total_len(&hdr) else {
                self.read_buf.clear();
                return Err(record(
                    ErrorTier::High,
                    Subsystem::Window,
                    "X11_PACKET_OVERFLOW",
                    "X11 server packet length overflow",
                ));
            };
            if total_len > MAX_X11_READ_BUF_BYTES {
                self.read_buf.clear();
                return Err(record(
                    ErrorTier::High,
                    Subsystem::Window,
                    "X11_PACKET_TOO_LARGE",
                    "X11 server packet exceeded safety limit",
                ));
            }
            if self.read_buf.len() - cursor < total_len {
                break;
            }
            cursor += total_len;

            match decode_x11_packet(
                &hdr,
                &self.keymap,
                self.wm_protocols_atom,
                self.wm_delete_window_atom,
            ) {
                DecodedX11Packet::DeadAccent(accent) => {
                    if let Some(old) = self.pending_accent.replace(accent) {
                        events.push(WindowEvent::TextInput { ch: old });
                    }
                }
                DecodedX11Packet::Event(mut ev) => {
                    let base = match ev {
                        WindowEvent::TextInput { ch } => Some(ch),
                        WindowEvent::KeyDown {
                            key: crate::KeyCode::Space,
                            ..
                        } => Some(' '),
                        _ => None,
                    };
                    if let Some(base) = base {
                        if let Some(accent) = self.pending_accent.take() {
                            if let Some(ch) = super::x11_proto::compose_latin(accent, base) {
                                ev = WindowEvent::TextInput { ch };
                            } else {
                                events.push(WindowEvent::TextInput { ch: accent });
                            }
                        }
                    } else if matches!(
                        ev,
                        WindowEvent::KeyDown { .. } | WindowEvent::FocusChanged { focused: false }
                    ) {
                        self.pending_accent = None;
                    }

                    if let WindowEvent::Resize { width, height } = ev {
                        if width == self.width && height == self.height {
                            continue;
                        }
                        self.width = width;
                        self.height = height;
                    }
                    if matches!(ev, WindowEvent::CloseRequested) {
                        self.open = false;
                    }
                    events.push(ev);
                }
                DecodedX11Packet::Expose { count: 0 } => {
                    should_repaint_on_expose = true;
                }
                DecodedX11Packet::Expose { .. } => {}
                DecodedX11Packet::ProtocolError {
                    error_code,
                    major_opcode,
                    minor_opcode,
                } => {
                    let _ = record(
                        ErrorTier::Medium,
                        Subsystem::Window,
                        "X11_PROTOCOL_ERROR",
                        format!(
                            "X11 protocol error code={error_code} major={major_opcode} minor={minor_opcode}"
                        ),
                    );
                }
                DecodedX11Packet::Ignored => {}
            }
        }

        if cursor > 0 {
            self.read_buf.drain(..cursor);
        }

        if should_repaint_on_expose && self.open && !self.last_rgba.is_empty() {
            let (w, h) = self.last_fb_dims;
            let cached = std::mem::take(&mut self.last_rgba);
            let res = self.blit_rgba_slices(w, h, &cached);
            self.last_rgba = cached;
            res?;
        }

        Ok(events)
    }

    fn present(&mut self, fb: &Framebuffer) -> Result<(), LumenError> {
        let expected_bytes = validate_framebuffer(fb, &self.limits)?;
        if fb.width == 0 || fb.height == 0 {
            return Ok(());
        }

        self.blit_rgba_slices(fb.width, fb.height, &fb.pixels[..expected_bytes])?;
        self.last_rgba.resize(expected_bytes, 0);
        self.last_rgba.copy_from_slice(&fb.pixels[..expected_bytes]);
        self.last_fb_dims = (fb.width, fb.height);
        Ok(())
    }

    fn set_cursor(&mut self, cursor: CursorIcon) -> Result<(), LumenError> {
        let xcursor = match cursor {
            CursorIcon::Default => 0,
            CursorIcon::Pointer => self.pointer_cursor,
        };
        let pkt = encode_change_window_cursor(self.window, xcursor);
        self.write_request(&pkt, ErrorTier::Medium, "X11_SET_CURSOR_FAILED")?;
        self.stream.flush().map_err(|err| {
            record(
                ErrorTier::Medium,
                Subsystem::Window,
                "X11_SET_CURSOR_FAILED",
                format!("failed flushing X11 cursor change: {err}"),
            )
        })?;
        Ok(())
    }

    fn set_title(&mut self, title: &str) -> Result<(), LumenError> {
        self.set_title_internal(title, ErrorTier::Medium)?;
        self.stream.flush().map_err(|err| {
            record(
                ErrorTier::Medium,
                Subsystem::Window,
                "X11_SET_TITLE_FAILED",
                format!("failed flushing X11 title change: {err}"),
            )
        })
    }

    fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn is_open(&self) -> bool {
        self.open
    }
}

impl Drop for X11Window {
    fn drop(&mut self) {
        let _ = self.stream.set_nonblocking(false);
        let mut cleanup = encode_free_gc(self.gc);
        cleanup.extend_from_slice(&encode_destroy_window(self.window));
        let _ = self.stream.write_all(&cleanup);
        let _ = self.stream.flush();
    }
}

fn connect_x11_socket(socket_path: &str) -> Result<UnixStream, LumenError> {
    if let Ok(stream) = UnixStream::connect(socket_path) {
        return Ok(stream);
    }

    if let Ok(addr) = SocketAddr::from_abstract_name(socket_path.as_bytes()) {
        if let Ok(stream) = UnixStream::connect_addr(&addr) {
            return Ok(stream);
        }
    }

    Err(record(
        ErrorTier::Critical,
        Subsystem::Window,
        "X11_CONNECT_FAILED",
        "failed to connect to X11 Unix domain socket",
    ))
}

fn load_xauthority_cookie(display_num: &str) -> Option<Vec<u8>> {
    let path = env::var_os("XAUTHORITY")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".Xauthority"))
        })?;

    let file = File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_XAUTH_FILE_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    let hostname = read_local_hostname();
    parse_xauthority_cookie(&bytes, display_num, hostname.as_deref())
}

fn read_local_hostname() -> Option<String> {
    if let Ok(host) = env::var("HOSTNAME") {
        let trimmed = host.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn alloc_xid(setup: &SetupInfo, counter: &mut u32) -> Result<u32, LumenError> {
    let id = allocate_xid(setup.resource_id_base, setup.resource_id_mask, *counter).ok_or_else(
        || {
            record(
                ErrorTier::Critical,
                Subsystem::Window,
                "X11_XID_EXHAUSTED",
                "exhausted X11 client resource ID mask",
            )
        },
    )?;
    *counter = counter.saturating_add(1);
    Ok(id)
}

fn intern_atom_sync(
    stream: &mut UnixStream,
    pending_events: &mut Vec<u8>,
    name: &str,
) -> Result<u32, LumenError> {
    let req = encode_intern_atom(false, name).map_err(|code| {
        record(
            ErrorTier::Critical,
            Subsystem::Window,
            code,
            "failed to encode InternAtom request",
        )
    })?;
    write_all_critical(stream, &req, "X11_INTERN_ATOM_FAILED")?;
    stream.flush().map_err(|err| {
        record(
            ErrorTier::Critical,
            Subsystem::Window,
            "X11_INTERN_ATOM_FAILED",
            format!("failed flushing InternAtom request: {err}"),
        )
    })?;

    let (hdr, _extra) = read_reply_sync(stream, pending_events)?;
    Ok(u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]))
}

fn query_keymap(
    stream: &mut UnixStream,
    pending_events: &mut Vec<u8>,
    setup: &SetupInfo,
) -> Result<KeyMap, LumenError> {
    if setup.min_keycode == 0 || setup.max_keycode < setup.min_keycode {
        return Ok(KeyMap::evdev_default());
    }
    let req =
        encode_get_keyboard_mapping(setup.min_keycode, setup.max_keycode).map_err(|code| {
            record(
                ErrorTier::Critical,
                Subsystem::Window,
                code,
                "invalid keyboard mapping range",
            )
        })?;
    write_all_critical(stream, &req, "X11_KEYMAP_FAILED")?;
    stream.flush().map_err(|err| {
        record(
            ErrorTier::Critical,
            Subsystem::Window,
            "X11_KEYMAP_FAILED",
            format!("failed flushing GetKeyboardMapping request: {err}"),
        )
    })?;

    let (hdr, payload) = read_reply_sync(stream, pending_events)?;
    Ok(KeyMap::from_x11_reply(setup.min_keycode, hdr[1], &payload))
}

fn read_reply_sync(
    stream: &mut UnixStream,
    pending_events: &mut Vec<u8>,
) -> Result<([u8; 32], Vec<u8>), LumenError> {
    loop {
        let mut hdr = [0u8; 32];
        read_exact_critical(stream, &mut hdr, "X11_REPLY_READ_FAILED")?;

        if hdr[0] == 0 {
            return Err(record(
                ErrorTier::Critical,
                Subsystem::Window,
                "X11_SETUP_PROTOCOL_ERROR",
                format!("X11 setup protocol error code={} major={}", hdr[1], hdr[10]),
            ));
        }

        let Some(total_len) = packet_total_len(&hdr) else {
            return Err(record(
                ErrorTier::Critical,
                Subsystem::Window,
                "X11_REPLY_OVERFLOW",
                "X11 reply length overflow",
            ));
        };
        if total_len > MAX_SETUP_REPLY_BYTES {
            return Err(record(
                ErrorTier::Critical,
                Subsystem::Window,
                "X11_REPLY_TOO_LARGE",
                "X11 reply exceeded safety limit",
            ));
        }

        let extra_len = total_len - 32;
        let mut extra = vec![0u8; extra_len];
        if extra_len > 0 {
            read_exact_critical(stream, &mut extra, "X11_REPLY_READ_FAILED")?;
        }

        if hdr[0] == 1 {
            return Ok((hdr, extra));
        }

        if pending_events.len().saturating_add(total_len) <= MAX_X11_READ_BUF_BYTES {
            pending_events.extend_from_slice(&hdr);
            pending_events.extend_from_slice(&extra);
        }
    }
}

fn write_all_critical(
    stream: &mut UnixStream,
    bytes: &[u8],
    code: &'static str,
) -> Result<(), LumenError> {
    stream.write_all(bytes).map_err(|err| {
        record(
            ErrorTier::Critical,
            Subsystem::Window,
            code,
            format!("X11 setup write failed: {err}"),
        )
    })
}

fn read_exact_critical(
    stream: &mut UnixStream,
    buf: &mut [u8],
    code: &'static str,
) -> Result<(), LumenError> {
    stream.read_exact(buf).map_err(|err| {
        record(
            ErrorTier::Critical,
            Subsystem::Window,
            code,
            format!("X11 setup read failed: {err}"),
        )
    })
}

fn clamp_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}
