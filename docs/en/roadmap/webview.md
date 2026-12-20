# Lumen WebView

**0.16.1 experimental preview** — The [Rust component](../architecture/webview.md) and [runtime SDKs](../architecture/distribution.md) support host windows, standalone pages and offscreen frames.

## Validation

1. Run the examples, SDK checks and local HTTP fixtures. Compare RGBA8 reference frames on Windows and Linux.
2. Verify blocked requests, cancellation, isolation between profiles, worker failure and recovery, and signed updates.
3. Validate the packaged client in Spark separately. Spark owns the browser UI and tabs. Preserve its existing engine integration until the adapter has passed compatibility checks.

## Remaining work

Serve requests a page makes after it loads (`fetch()`, scripts and images added by scripts) through the host, so applications that load code on demand start inside a view. Track API stability, persistent profiles, platform coverage and browser integration before a stable release. The tag workflow publishes preview artifacts after signing and registry configuration.
