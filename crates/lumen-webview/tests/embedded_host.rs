//! Run through a real application entry point, including the child process.
//! The default Rust test harness uses a different stack and consumes arguments.
use lumen_webview::{initialize, LumenError, LumenWebView};

fn main() -> Result<(), LumenError> {
    initialize();
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("embedded_host");
    let mut view = LumenWebView::builder()
        .with_size(800, 480)
        .build_offscreen()?;
    view.load_html(include_str!("../examples/demo.html"))?;
    assert_eq!(&view.frame()?.pixels[..4], &[16, 24, 42, 255]);

    // A font-independent reference with a sharp row boundary.
    view.resize(32, 24)?;
    view.load_html("<style>body{margin:0;background:#123456}div{height:8px;background:#abcdef}</style><body><div></div></body>")?;
    let frame = view.frame()?;
    let mut expected = [0xab, 0xcd, 0xef, 255].repeat(32 * 8);
    expected.extend([0x12, 0x34, 0x56, 255].repeat(32 * 16));
    assert!(frame.pixels == expected);
    view.close()?;
    assert!(view.is_closed());
    Ok(())
}
