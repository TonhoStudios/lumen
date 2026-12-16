use lumen_error::{record, ErrorTier, Subsystem};
use lumen_webview::{initialize, LumenError, LumenWebView};

fn main() -> Result<(), LumenError> {
    initialize();
    let mut view = LumenWebView::builder()
        .with_size(800, 480)
        .build_offscreen()?;
    view.load_html(include_str!("demo.html"))?;
    let frame = view.frame()?;
    let image = lumen_display::Framebuffer {
        width: frame.width,
        height: frame.height,
        pixels: frame.pixels.to_vec(),
    };
    let png = lumen_raster_cpu::encode_png(&image)?;
    view.close()?;
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/webview.png");
    std::fs::write(&path, png).map_err(|_| {
        record(
            ErrorTier::Medium,
            Subsystem::Engine,
            "WEBVIEW_PNG_WRITE",
            "could not write example PNG",
        )
    })?;
    println!("Saved {}", path.display());
    Ok(())
}
