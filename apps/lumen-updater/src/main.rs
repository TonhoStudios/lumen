//! Offline installer for a signed, platform-specific update bundle.
//! Public key is pinned at compile time. Only replace known sibling files.
use lumen_error::{record, ErrorTier, Subsystem};
use std::{
    env, fs,
    io::{self, Read, Write},
    path::Path,
};

#[cfg(windows)]
const FILES: [&str; 4] = [
    "LumenWebView.exe",
    "LumenContent.exe",
    "LumenWebView.dll",
    "runtime.json",
];
#[cfg(not(windows))]
const FILES: [&str; 4] = [
    "lumen-webview",
    "lumen-content",
    "liblumen_webview.so",
    "runtime.json",
];

fn invalid() -> io::Error {
    io::Error::other("invalid update")
}
fn key() -> io::Result<[u8; 32]> {
    let hex = option_env!("LUMEN_UPDATE_PUBLIC_KEY").ok_or_else(invalid)?;
    if hex.len() != 64 || !hex.is_ascii() {
        return Err(invalid());
    }
    let mut key = [0; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).map_err(|_| invalid())?;
    }
    Ok(key)
}

fn read_bundle(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(96 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() < 80 || bytes.len() > 96 * 1024 * 1024 {
        return Err(invalid());
    }
    let (signature, body) = bytes.split_at(64);
    lumen_net::tls::verify_distribution(&key()?, body, signature).map_err(|_| invalid())?;
    Ok(bytes)
}

fn unpack(bytes: &[u8], dir: &Path, previous: (u32, u32, u32)) -> io::Result<()> {
    let prefix = if cfg!(windows) {
        b"LUP1win64"
    } else {
        b"LUP1lin64"
    };
    let mut data = bytes.strip_prefix(prefix).ok_or_else(invalid)?;
    let mut word = || -> io::Result<u32> {
        let mut b = [0; 4];
        data.read_exact(&mut b)?;
        Ok(u32::from_le_bytes(b))
    };
    let next = (word()?, word()?, word()?);
    if next <= previous || next.0 != previous.0 {
        return Err(invalid());
    }
    for name in FILES {
        let mut b = [0; 4];
        data.read_exact(&mut b)?;
        let len = u32::from_le_bytes(b) as usize;
        if len == 0 || len > data.len() {
            return Err(invalid());
        }
        let mut file = fs::File::create_new(dir.join(name))?;
        file.write_all(&data[..len])?;
        file.sync_all()?;
        #[cfg(unix)]
        if name.starts_with("lumen-") {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o755))?;
        }
        data = &data[len..];
    }
    if !data.is_empty() {
        return Err(invalid());
    }
    Ok(())
}

fn switch(root: &Path, source: &Path, backup: &Path) -> io::Result<()> {
    fs::create_dir(backup)?;
    for (i, name) in FILES.iter().enumerate() {
        let active = root.join(name);
        let saved = backup.join(name);
        let result =
            fs::rename(&active, &saved).and_then(|_| fs::rename(source.join(name), &active));
        if let Err(e) = result {
            if saved.exists() {
                fs::rename(saved, active)?;
            }
            for old in FILES[..i].iter().rev() {
                fs::rename(root.join(old), source.join(old))?;
                fs::rename(backup.join(old), root.join(old))?;
            }
            return Err(e);
        }
    }
    Ok(())
}

fn run() -> io::Result<()> {
    let exe = env::current_exe()?;
    let root = exe.parent().ok_or_else(invalid)?;
    let backup = root.join("previous");
    let mut args = env::args_os().skip(1);
    let op = args.next().ok_or_else(invalid)?;
    let work = root.join(format!("staging-{}", std::process::id()));
    if op == "--rollback" {
        switch(root, &backup, &work)?;
        return fs::remove_dir(backup);
    }
    if op != "--apply" {
        return Err(invalid());
    }
    let bytes = read_bundle(Path::new(&args.next().ok_or_else(invalid)?))?;
    let meta = fs::read_to_string(root.join("runtime.json"))?;
    let version = meta
        .split_once("\"version\":\"")
        .and_then(|(_, s)| s.split('"').next())
        .ok_or_else(invalid)?;
    let mut parts = version
        .split('.')
        .map(|s| s.parse::<u32>().map_err(|_| invalid()));
    let mut part = || parts.next().ok_or_else(invalid)?;
    let current = (part()?, part()?, part()?);
    fs::create_dir(&work)?;
    unpack(&bytes[64..], &work, current)?;
    if backup.exists() {
        fs::rename(
            &backup,
            root.join(format!("archived-{}", std::process::id())),
        )?;
    }
    switch(root, &work, &backup)?;
    fs::remove_dir(work)
}

fn main() {
    if run().is_err() {
        let _ = record(
            ErrorTier::High,
            Subsystem::Engine,
            "UPDATE_FAILED",
            "runtime update failed or no verification key configured",
        );
        eprintln!("Update rejected. Check signature, target, version and permissions.");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_malformed_and_old_packages() {
        assert!(unpack(b"bad", Path::new(""), (0, 0, 0)).is_err());
        let mut data = if cfg!(windows) {
            b"LUP1win64".to_vec()
        } else {
            b"LUP1lin64".to_vec()
        };
        data.extend([0; 12]);
        assert!(unpack(&data, Path::new(""), (0, 16, 1)).is_err());
    }
}
