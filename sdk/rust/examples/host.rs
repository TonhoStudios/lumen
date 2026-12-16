use lumen_runtime_client::WebView;
fn main() -> std::io::Result<()> {
    let mut view = WebView::new()?;
    view.load_html("<title>Rust</title>")?;
    assert_eq!(view.command("title")?, b"Rust");
    view.close()
}
