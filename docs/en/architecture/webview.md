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

Views load pages under the browsing resource profile (`ResourceLimits::browsing`), in the host and in the content worker, so real web pages fit and scripts are bounded by time rather than by a small step count. Invalid size and excessive HTML are rejected before replacing the frame. A blocked navigation returns `WEBVIEW_NAVIGATION_BLOCKED` and keeps the view usable. Script evaluation errors also leave the view usable. Transport failures retire the view. Create a new one and reload the HTML. Diagnostics use [sanitized logging](../security/limits-and-logging.md).

## How a page reaches the worker

- The host downloads the page and its subresources but never parses untrusted image formats: images travel encoded and the content worker decodes them. One image that fails to decode is left out with a warning; the page still loads.
- Each subresource travels in its own IPC frame (`ViewRequest::Asset`) before the document, so no frame has to hold a whole page. The worker bounds what it keeps by `max_subresources_per_document` and `max_sandbox_memory_bytes`.
- The worker sends the pixels of each image once (`ContentToHost::ImageData`), keyed by a digest of their content. Frames (`ContentToHost::ViewFrame`) then refer to images by that digest, so scrolling or repainting does not send pixels again. After each frame the host keeps only the images that frame draws, and the worker assumes exactly that, so both sides stay in step. An image larger than one IPC frame is left out of the frame with a `medium` diagnostic.
- While the worker handles a request it sends `ContentToHost::Busy` whenever it made progress since the last signal. The host restarts its `worker_timeout_ms` wait on each signal, so a page that hydrates for longer than the timeout keeps working, while a worker that stops advancing still times out with `WORKER_IPC_TIMEOUT`. Work that keeps advancing is bounded by the worker's own limits, such as `max_script_task_ms`.
- The worker has no network access. Requests a page makes after it loads (`fetch()`, `XMLHttpRequest`, scripts and images added by scripts) travel to the host as `ContentToHost::Fetch`. The host fetches them with the view's cookie jar, adds and stores cookies itself, strips headers it owns (such as `Cookie` and `Host`), counts each request against `max_subresources_per_document` and answers with `HostToContent::FetchResponse` or `FetchFailed`. Pages from `load_html`, local files and views whose permissions disable the network are refused with `FETCH_NETWORK_DENIED`. Several requests can wait at once, and cancelling a script task ends its wait.
- The host decides what servers learn about the page's address. The page's `Referrer-Policy` header and its referrer travel with the document (`ViewDocument`), and each `Fetch` names the referrer and policy it wants. The host drops any `Referer` header from the worker and only accepts a referrer of the document's own origin; anything else is sent without one and recorded as `FETCH_REFERRER_DENIED`. For a followed link the worker only reports the link's policy: the address comes from the host. History entries load again with the referrer they had.
- Scripts in the content process run on its large script stack, so deeply nested framework code does not stop with `SCRIPT_CALL_DEPTH` inside a view.
