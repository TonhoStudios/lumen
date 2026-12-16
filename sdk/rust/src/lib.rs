#![forbid(unsafe_code)]
//! Rust SDK for the separately installed Lumen WebView runtime.
use std::{
    env,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

pub struct WebView {
    child: Child,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Lumen protocol")
}

pub fn discover() -> io::Result<PathBuf> {
    let binary = if cfg!(windows) {
        "LumenWebView.exe"
    } else {
        "lumen-webview"
    };
    if let Some(p) = env::var_os("LUMEN_RUNTIME") {
        return Ok(PathBuf::from(p));
    }
    let app = env::current_exe()?;
    let portable = app.with_file_name("Lumen").join(binary);
    if portable.is_file() {
        return Ok(portable);
    }
    if cfg!(windows) {
        Ok(
            PathBuf::from(env::var_os("LOCALAPPDATA").ok_or_else(invalid)?)
                .join("Lumen/Runtime")
                .join(binary),
        )
    } else {
        Ok(PathBuf::from("/opt/lumen/runtime").join(binary))
    }
}

impl WebView {
    pub fn new() -> io::Result<Self> {
        Self::open(discover()?)
    }
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        if !path.is_absolute() {
            return Err(invalid());
        }
        let mut cmd = Command::new(path);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let child = cmd
            .arg("--stdio")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut view = Self { child };
        if !view.command("version")?.starts_with(b"1 ") {
            return Err(invalid());
        }
        Ok(view)
    }

    /// One synchronous request. Binary responses are owned by the caller.
    pub fn command(&mut self, command: &str) -> io::Result<Vec<u8>> {
        if command.is_empty() || command.len() > 4 * 1024 * 1024 + 32 {
            return Err(invalid());
        }
        let input = self.child.stdin.as_mut().ok_or_else(invalid)?;
        input.write_all(&(command.len() as u32).to_le_bytes())?;
        input.write_all(command.as_bytes())?;
        input.flush()?;
        let out = self.child.stdout.as_mut().ok_or_else(invalid)?;
        let mut header = [0; 4];
        out.read_exact(&mut header)?;
        let len = u32::from_le_bytes(header) as usize;
        if !(1..=72 * 1024 * 1024).contains(&len) {
            return Err(invalid());
        }
        let mut status = [0];
        out.read_exact(&mut status)?;
        let mut data = vec![0; len - 1];
        out.read_exact(&mut data)?;
        if status[0] != 0 {
            return Err(io::Error::other(
                String::from_utf8_lossy(&data).into_owned(),
            ));
        }
        Ok(data)
    }
    pub fn load_html(&mut self, html: &str) -> io::Result<()> {
        self.command(&format!("html {html}")).map(drop)
    }
    pub fn load_url(&mut self, url: &str) -> io::Result<()> {
        self.command(&format!("url {url}")).map(drop)
    }
    pub fn load_file(&mut self, path: &str) -> io::Result<()> {
        self.command(&format!("file {path}")).map(drop)
    }
    pub fn resize(&mut self, w: u32, h: u32) -> io::Result<()> {
        self.command(&format!("resize {w} {h}")).map(drop)
    }
    pub fn attach(&mut self, parent: usize, x: i16, y: i16) -> io::Result<()> {
        self.command(&format!("attach {parent} {x} {y}")).map(drop)
    }
    pub fn show(&mut self) -> io::Result<()> {
        self.command("show").map(drop)
    }
    pub fn frame(&mut self) -> io::Result<Vec<u8>> {
        self.command("frame")
    }
    pub fn close(mut self) -> io::Result<()> {
        self.shutdown()
    }
    fn shutdown(&mut self) -> io::Result<()> {
        if self.child.stdin.is_none() {
            return Ok(());
        }
        let result = self.command("close");
        self.child.stdin.take();
        let status = self.child.wait()?;
        if status.success() {
            Ok(())
        } else {
            result.map(drop)
        }
    }
}
impl Drop for WebView {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}
