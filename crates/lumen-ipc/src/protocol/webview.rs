use super::{corrupt_frame, LumenError, PayloadReader, PayloadWriter};
use lumen_window::{KeyCode, MouseButton, WindowEvent};

#[derive(Debug, Default, Clone, PartialEq)]
pub struct ViewInfo {
    pub title: String,
    pub value: String,
    pub navigate: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ViewAsset {
    Style(String),
    Script(String),
    Font(Vec<u8>),
    Image(u32, u32, Vec<u8>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ViewDocument {
    pub html: String,
    pub url: String,
    pub width: u32,
    pub height: u32,
    pub assets: Vec<(String, ViewAsset)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ViewRequest {
    Document(ViewDocument),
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

impl ViewRequest {
    pub(super) fn encode(&self, w: &mut PayloadWriter) -> Result<(), LumenError> {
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
                w.write_u32(
                    u32::try_from(doc.assets.len()).map_err(|_| corrupt_frame("asset count"))?,
                )?;
                for (key, item) in &doc.assets {
                    w.write_str(key)?;
                    match item {
                        ViewAsset::Style(s) => {
                            w.write_u8(0)?;
                            w.write_str(s)?
                        }
                        ViewAsset::Script(s) => {
                            w.write_u8(1)?;
                            w.write_str(s)?
                        }
                        ViewAsset::Font(b) => {
                            w.write_u8(2)?;
                            w.write_bytes_with_len(b)?
                        }
                        ViewAsset::Image(x, y, b) => {
                            w.write_u8(3)?;
                            w.write_u32(*x)?;
                            w.write_u32(*y)?;
                            w.write_bytes_with_len(b)?
                        }
                    }
                }
                Ok(())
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

    pub(super) fn decode(r: &mut PayloadReader<'_>) -> Result<Self, LumenError> {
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
            15 => {
                let width = r.read_u32()?;
                let height = r.read_u32()?;
                let url = r.read_string()?;
                let html = r.read_string()?;
                let count = r.read_u32()?;
                if count > 4096 {
                    return Err(corrupt_frame("asset count"));
                }
                let mut assets = Vec::new();
                for _ in 0..count {
                    let key = r.read_string()?;
                    let asset = match r.read_u8()? {
                        0 => ViewAsset::Style(r.read_string()?),
                        1 => ViewAsset::Script(r.read_string()?),
                        2 => ViewAsset::Font(r.read_bytes_with_len()?.to_vec()),
                        3 => ViewAsset::Image(
                            r.read_u32()?,
                            r.read_u32()?,
                            r.read_bytes_with_len()?.to_vec(),
                        ),
                        _ => return Err(corrupt_frame("asset kind")),
                    };
                    assets.push((key, asset));
                }
                return Ok(Self::Document(ViewDocument {
                    width,
                    height,
                    url,
                    html,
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
}
