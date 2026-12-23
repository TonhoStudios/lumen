# Lumen WebView distribution

Version 0.16.3 is an experimental x64 preview. APIs may change. The executable and the SDKs share protocol 1. Publication depends on registry access and a signed release.

## Run a page

Extract the complete portable runtime or install the shared runtime. Keep the content helper, native library and runtime together. Windows uses `%LOCALAPPDATA%\Lumen\Runtime`. Linux packages install into `/opt/lumen/runtime` and the executable is `lumen-webview`. Run without arguments for the demo.

```powershell
LumenWebView.exe --file "C:\app\index.html" --width 1024 --height 720
LumenWebView.exe --url https://example.org --frameless
LumenWebView.exe --file "C:\app\index.html" --png preview.png
```

## Integrate a client

| Language | Package | Channel |
| --- | --- | --- |
| Rust | `lumen-webview` | crates.io |
| C / C++ | `lumen-webview` | CMake, vcpkg |
| C# | `Lumen.WebView` | NuGet |
| Python | `lumen-webview` | PyPI |
| Node.js | `lumen-webview` | npm |
| Java | `io.github.tonhostudios:lumen-webview` | Maven Central |
| Go | `github.com/TonhoStudios/lumen/sdk/go` | Go Modules |

The SDK archive includes runtime archives, sources and runnable examples. The Rust source client is named `lumen-runtime-client` in this workspace and packaged as `lumen-webview`. The [in-tree WebView](webview.md) remains available to engine developers. For CMake, set `LUMEN_RUNTIME_DIR`, add `sdk/c` as a subdirectory and link `Lumen::WebView`.

Use an absolute path to the executable in the constructor or set `LUMEN_RUNTIME`. Otherwise the clients look for a portable `Lumen` folder beside the application, then the shared installation. Python loads the native library beside the runtime. For C#, copy the native library beside the application as `LumenWebView.dll` or `libLumenWebView.so`. Keep it synchronized with the runtime.

```python
from lumen_webview import WebView

with WebView(640, 360) as view:
    view.load_html("<title>Preview</title><h1>Lumen</h1>")
    print(view.evaluate("document.title"))
    rgba = view.command("frame")[8:]
```

## Protocol and ownership

Each view starts its own runtime with `--stdio`. C, C++, C# and Python use the native ABI. Rust, Node.js, Go and Java use the same pipe protocol directly. A request contains a little-endian 32-bit byte count followed by a UTF-8 command and an optional argument separated by the first space. Limit requests to 4 MiB plus 32 bytes. Responses use the same framing and start with one status byte, zero for success and one for an error code. Reject replies above 72 MiB. Check the first field of `version` before loading a document.

```text
version    html HTML    file PATH    url URL    address    title
history    back    forward    reload    stop    event    close
resize WIDTH HEIGHT    attach PARENT X Y    show    frame    png
tick MS    click X Y    hover X Y    scroll DX DY    text TEXT
key NAME    focus true|false    eval JS    allow ORIGIN    send TEXT    receive
permissions all|web|local|inline    profile NAME    clear-cookies    clear-storage
```

- Each call returns one reply. `event` consumes a queued event, or returns empty. The queue keeps the latest 128 events. A pipelined `stop` cancels the active explicit URL load. Synchronous wrappers serialize calls. Keep blocking calls off the UI thread. The ABI binds each numeric handle to its creating thread. Copy reply data inside the callback.
- `attach` creates a child of the supplied HWND or X11 XID at physical pixel coordinates. Use `resize` for size changes. `show` opens a separate window. Keep the client alive until the host is done. `frame` starts with two little-endian 32-bit dimensions, followed by top-down RGBA8 pixels with a stride of four bytes per pixel. Advance offscreen timers with `tick`.
- `permissions` governs subsequent top-level loads. The default is `all`. Inline HTML has an opaque origin. Only the host selects local files. File assets stay within the document directory. HTTP(S) links navigate through the host. External form submissions are blocked. Network resources are loaded for the document, with no live script network resolver in the worker.
- `eval` accepts trusted host code and returns primitive values as text. Call `allow` with the exact current web origin before messaging. A page uses `window.lumen.postMessage(text)` and `window.lumen.onmessage`. The host uses `receive` and `send`. Navigation clears permission.
- Profiles keep cookies in memory per view. Switching profiles replaces the document and history. DOM storage is private to each load. `clear-storage` resets the active profile and page. On a failed worker exchange the runtime starts a fresh worker and emits `recovered`. Reload explicitly. Closing the client retires the worker.
- For Spark, use one client per tab. The existing viewport can use `png` with Base64 encoding in the adapter or consume `frame` directly. Map tab actions to commands and query `history`, `address` and `title`. Keep the current integration until the separate migration is validated.

## Build and release

Use Rust stable, Python 3.11+, Node.js with npm, Go 1.21+, JDK 17+, .NET 10, C/C++ build tools, Inno Setup 6 on Windows, and dpkg and rpm on Linux. The signing test uses Python cryptography with a disposable key.

```sh
cargo build --workspace --release --locked
python tools/distribution/integration.py
python tools/distribution/package.py
python tools/distribution/smoke.py
python tools/distribution/registries.py
python tools/distribution/test_update.py
```

The output is under `target/distribution/0.16.3`. Verify `SHA256SUMS` before installing. The offline updater accepts `--apply PATH_TO_UPDATE_LUP` and `--rollback`. Close running views first. An update must be signed for this platform and have a newer compatible version. Local builds without a pinned key reject updates. No automatic downloads occur.

### Publishing from a tag

Set the repository variable `LUMEN_UPDATE_PUBLIC_KEY` to the 32-byte Ed25519 public key in hex. For the first release, set `LUMEN_FIRST_RELEASE_TAG=v0.16.1` and manually push that tag when ready. The workflow checks the four unpublished package names and the npm placeholder owned by `tonhostudios` before signing. A lookup failure or a conflict stops publication. On retry, only a matching completion marker in the draft permits an existing package. An empty search result does not reserve a name.

After the first release, verify ownership of all five packages and set `LUMEN_REGISTRY_NAMES_VERIFIED=true` for future versions. Remove `LUMEN_FIRST_RELEASE_TAG` after completion. Neither setting triggers publication.

Restrict the `release` environment to version tags. Store only `LUMEN_UPDATE_KEY_B64` (base64 PKCS#8 PEM), `GPG_PRIVATE_KEY` (noninteractive armored signing key), `CENTRAL_TOKEN` (base64 of the Central token username and password separated by a colon) and `CARGO_REGISTRY_TOKEN` there. Publish the public GPG key before the Maven upload. A Rust token limited to `publish-new` covers only the first crate upload.

Configure trusted publishing for PyPI and npm (`lumen-webview`) and NuGet (`Lumen.WebView`, owner `Tonho`). Each policy must match `TonhoStudios/lumen`, workflow `release.yml` and environment `release`. Enable direct publishing on npm with the `preview` tag. Only the publishing job requests OIDC tokens. Twine and npm authenticate automatically. NuGet/login supplies a temporary key to the .NET upload step. Run `python tools/distribution/test_release.py` to check the release logic offline.

The workflow builds both platforms, verifies signatures in tests, signs updates and checksums, creates a draft and records completed registry uploads. Retry the failed job using the same artifacts. Inspect any registry that accepted an upload before the completion marker was saved. The vcpkg Git registry uses branch `lumen-vcpkg` and the Go module uses tag `sdk/go/vVERSION` (for example `sdk/go/v0.16.2`). The GitHub release is marked experimental. Some registries treat the numeric version as stable.
