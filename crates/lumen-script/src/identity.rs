//! Browser identity that scripts read through `navigator`.
//!
//! Must match `lumen_net::identity::USER_AGENT`, which Lumen sends as the
//! `User-Agent` request header; an engine test keeps both values identical.

/// Value of `navigator.userAgent` for the current platform.
#[cfg(target_os = "windows")]
pub const NAVIGATOR_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36 Lumen/0.16";
/// Value of `navigator.userAgent` for the current platform.
#[cfg(not(target_os = "windows"))]
pub const NAVIGATOR_USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36 Lumen/0.16";

/// Value of `navigator.platform` for the current platform.
#[cfg(target_os = "windows")]
pub const NAVIGATOR_PLATFORM: &str = "Win32";
/// Value of `navigator.platform` for the current platform.
#[cfg(not(target_os = "windows"))]
pub const NAVIGATOR_PLATFORM: &str = "Linux x86_64";

/// Value of `navigator.appVersion`: the user agent without its `Mozilla/` prefix.
pub fn navigator_app_version() -> &'static str {
    NAVIGATOR_USER_AGENT
        .strip_prefix("Mozilla/")
        .unwrap_or(NAVIGATOR_USER_AGENT)
}
