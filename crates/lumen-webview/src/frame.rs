use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Rgba8,
}

/// Packed top-to-bottom rows. The slice borrows the view until its next mutation.
#[derive(Debug, Clone, Copy)]
pub struct Frame<'a> {
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub format: PixelFormat,
    pub pixels: &'a [u8],
}

impl LumenWebView {
    pub(super) fn buffer(&self) -> Result<&Framebuffer, LumenError> {
        self.ensure_open()?;
        self.pixels.as_ref().ok_or_else(|| {
            error(
                "WEBVIEW_NO_DOCUMENT",
                "load a document before accessing a frame",
            )
        })
    }

    pub fn needs_redraw(&self) -> bool {
        self.redraw
    }
    pub fn cursor(&self) -> CursorIcon {
        self.cursor
    }

    /// Borrow the latest frame without copying and acknowledge the redraw.
    pub fn frame(&mut self) -> Result<Frame<'_>, LumenError> {
        self.redraw = false;
        let fb = self.buffer()?;
        Ok(Frame {
            width: fb.width,
            height: fb.height,
            stride: fb.width as usize * 4,
            format: PixelFormat::Rgba8,
            pixels: &fb.pixels,
        })
    }

    /// Present to a full-window surface. For subregions, composite [Self::frame] in the host.
    pub fn present(&mut self, window: &mut impl WindowBackend) -> Result<(), LumenError> {
        let fb = self.buffer()?;
        if !window.is_open() {
            return Err(error("WEBVIEW_WINDOW_CLOSED", "host window is closed"));
        }
        window.set_cursor(self.cursor)?;
        window.present(fb)?;
        self.redraw = false;
        Ok(())
    }
}
