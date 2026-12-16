# Embedding Lumen WebView

For the packaged client and runtime, see [distribution](distribution.md). The following examples use the in-tree engine API.

Add the workspace crate `lumen-webview` as a path dependency. For native windows also use `lumen-window`. Run these commands from the workspace root.

```sh
cargo run -p lumen-webview --example windowed
cargo run -p lumen-webview --example offscreen
cargo test -p lumen-webview
```

The [windowed example](../../../crates/lumen-webview/examples/windowed.rs) opens a form. Press Escape to close just the view and Enter to reopen it. The [offscreen example](../../../crates/lumen-webview/examples/offscreen.rs) saves the same page to `target/webview.png`.

## Process startup and ownership

Call `initialize()` first in `main`, before argument parsing or window creation. Each view launches the current executable as a content worker. In that child, initialization runs the sandbox loop and exits. The executable must be available to launch again. No separate helper is needed.

```rust
use lumen_webview::{initialize, LumenError, LumenWebView};

fn main() -> Result<(), LumenError> {
    initialize();
    let mut view = LumenWebView::builder()
        .with_size(640, 360)
        .build_offscreen()?;
    view.load_html("<h1>Lumen</h1>")?;
    let frame = view.frame()?;
    assert_eq!(frame.pixels.len(), frame.stride * frame.height as usize);
    view.close()
}
```

## Event loop and frames

- On the UI thread, use `LumenWebView::builder().build(&window)?` to start at the window size. An explicit `with_size` overrides it. Offscreen defaults to 800 × 600. Use physical pixels and skip zero sizes while minimized.
- The host polls events. Forward `WindowEvent` values with `handle_event` and call `tick(elapsed_ms)` once per iteration. Calls are synchronous and return errors directly. There are no host callbacks. Forwarding `CloseRequested` closes only the view.
- When `needs_redraw()` is true, call `present(&mut window)` for a full surface or `frame()` to composite into a rectangle or upload a texture. Both acknowledge the redraw. Translate pointer coordinates to the rectangle and route focus in the host.
- A frame borrows tightly packed RGBA8 pixels from top to bottom. The byte stride is `width * 4`. Copy the slice before mutating the view if the pixels must outlive the borrow. The host rasterizes the validated display list.
- `close()` is idempotent. Dropping the view also retires the worker. Neither operation closes the host window.

## Isolation and failures

Each `load_html` creates a fresh document with private storage, an opaque origin serialized as `null` and no network or file loader. Inline styles and scripts run locally. External links and form navigation are blocked. Use `load_url` for HTTP(S) or `load_file` for an explicitly selected local document. The host resolves its assets. `with_content_executable` accepts an absolute helper path and removes the self-launch requirement.

Default resource limits apply. Invalid size and excessive HTML are rejected before replacing the frame. A blocked navigation returns `WEBVIEW_NAVIGATION_BLOCKED` and keeps the view usable. Script evaluation errors also leave the view usable. Transport failures retire the view. Create a new one and reload the HTML. Diagnostics use [sanitized logging](../security/limits-and-logging.md).
