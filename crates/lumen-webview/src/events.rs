use super::*;

impl LumenWebView {
    /// Resize in physical pixels. Zero dimensions are rejected even before loading.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), LumenError> {
        self.ensure_open()?;
        builder::validate(width, height)?;
        if self.size == (width, height) {
            return Ok(());
        }
        if self.pixels.is_none() {
            self.size = (width, height);
            return Ok(());
        }
        self.update(ViewRequest::Event(WindowEvent::Resize { width, height }))
    }

    /// Pointer coordinates are relative to the view. CloseRequested retires this view.
    pub fn handle_event(&mut self, event: WindowEvent) -> Result<(), LumenError> {
        match event {
            WindowEvent::CloseRequested => self.close(),
            WindowEvent::NavigateBack => self.back(),
            WindowEvent::NavigateForward => self.forward(),
            WindowEvent::Resize { width, height } => self.resize(width, height),
            _ => {
                self.buffer()?;
                self.update(ViewRequest::Event(event))
            }
        }
    }

    /// Advance animations and script timers by elapsed milliseconds.
    pub fn tick(&mut self, elapsed_ms: u64) -> Result<(), LumenError> {
        self.buffer()?;
        self.update(ViewRequest::Tick(elapsed_ms))
    }
}
