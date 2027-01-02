use super::*;
use lumen_display::Framebuffer;
use lumen_error::ScopedThreadLogDir;
use std::cell::Cell;

struct TestWindow<'a> {
    events: Box<dyn FnMut() -> Vec<WindowEvent> + 'a>,
    presented: &'a Cell<bool>,
}

impl WindowBackend for TestWindow<'_> {
    fn poll_events(&mut self) -> Result<Vec<WindowEvent>, LumenError> {
        Ok((self.events)())
    }
    fn present(&mut self, frame: &Framebuffer) -> Result<(), LumenError> {
        assert!(!frame.pixels.is_empty());
        self.presented.set(true);
        Ok(())
    }
    fn set_cursor(&mut self, _: CursorIcon) -> Result<(), LumenError> {
        Ok(())
    }
    fn set_title(&mut self, _: &str) -> Result<(), LumenError> {
        Ok(())
    }
    fn size(&self) -> (u32, u32) {
        (40, 40)
    }
    fn is_open(&self) -> bool {
        true
    }
}

#[test]
fn native_thread_presents_timer_changes_then_closes() {
    let _logs = ScopedThreadLogDir::new_temp("window_worker_timer");
    let mut session = NavigatorSession::new(RenderOptions {
        width: 40,
        height: 40,
        ..RenderOptions::default()
    });
    session
        .load_html_with_images(
            "<body>old<script>setTimeout(() => document.body.textContent = 'new', 10)</script>",
            HashMap::new(),
        )
        .unwrap();
    let shown = Cell::new(false);
    let mut polls = 0;
    let window = TestWindow {
        presented: &shown,
        events: Box::new(|| {
            polls += 1;
            if shown.get() || polls > 200 {
                vec![WindowEvent::CloseRequested]
            } else {
                Vec::new()
            }
        }),
    };
    session.run_window(window, |err| panic!("{err}")).unwrap();
    assert!(shown.get());
}

#[test]
fn close_interrupts_wait_for_a_frame_even_without_a_worker_reply() {
    let _logs = ScopedThreadLogDir::new_temp("window_worker_close");
    let session = NavigatorSession::new(RenderOptions::default());
    let cancel = session.active_cancellation_token();
    let shown = Cell::new(false);
    let mut events = [WindowEvent::NavigateBack, WindowEvent::CloseRequested].into_iter();
    let window = TestWindow {
        presented: &shown,
        events: Box::new(|| vec![events.next().unwrap()]),
    };
    let (send, jobs) = sync_channel(1);
    let (_ready, frames) = sync_channel(1);
    pump(Box::new(session), window, |_| unreachable!(), send, frames).unwrap();
    assert_eq!(jobs.try_recv().unwrap().1, [WindowEvent::NavigateBack]);
    assert!(cancel.is_cancelled());
    assert!(!shown.get());
}

#[test]
fn pending_input_coalesces_motion_preserves_key_order_and_is_bounded() {
    let logs = ScopedThreadLogDir::new_temp("window_worker_input");
    let shown = Cell::new(false);
    let motion = |x| WindowEvent::MouseMove { x, y: 0.0 };
    let key = WindowEvent::TextInput { ch: 'a' };
    let mut window = TestWindow {
        presented: &shown,
        events: Box::new(|| {
            vec![
                motion(1.0),
                motion(2.0),
                key.clone(),
                motion(3.0),
                WindowEvent::NavigateBack,
            ]
        }),
    };
    let mut input = Vec::new();
    assert!(poll(&mut window, &mut input, 3).unwrap());
    assert_eq!(input, [motion(2.0), key.clone(), motion(3.0)]);
    let log = std::fs::read_to_string(logs.path().join("medium.jsonl")).unwrap();
    assert!(log.contains("WINDOW_INPUT_LIMIT"));
}
