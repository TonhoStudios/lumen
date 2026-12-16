from lumen_webview import WebView

with WebView(128, 96) as view:
    view.load_html("<title>Python</title>")
    assert view.evaluate("document.title") == "Python"
    assert len(view.command("frame")) == 128 * 96 * 4 + 8
