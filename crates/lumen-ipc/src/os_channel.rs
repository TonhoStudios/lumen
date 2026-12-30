#![forbid(unsafe_code)]

//! OS-backed streaming IPC channel (`OsIpcChannel`) and header-first `LIPC` framing helpers.
//!
//! Uses `std::os::unix::net::UnixStream::pair` on Unix/Linux and loopback TCP (`127.0.0.1`)
//! streams on Windows with `0` `unsafe` code and `0` external dependencies.

use std::io::{self, Read, Write};
use std::marker::PhantomData;
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::ResourceLimits;

use crate::channel::{IpcChannel, IpcMessage};

const LIPC_MAGIC: [u8; 4] = *b"LIPC";
const LIPC_HEADER_BYTES: usize = 8;

/// Serializes `msg` into a bounded `LIPC` frame and writes it completely to `writer`, flushing
/// immediately.
pub fn write_lipc_frame<W: Write, M: IpcMessage>(
    writer: &mut W,
    msg: &M,
    limits: &ResourceLimits,
) -> Result<usize, LumenError> {
    let frame = msg.encode_ipc(limits)?;
    let frame_len = frame.len();
    if let Err(err) = writer.write_all(&frame).and_then(|()| writer.flush()) {
        return Err(record(
            ErrorTier::High,
            Subsystem::Ipc,
            "IPC_CHANNEL_CLOSED",
            format!("failed to write LIPC frame: {err}"),
        ));
    }
    Ok(frame_len)
}

/// Reads and validates a single `LIPC` frame from `reader`, validating the 8-byte header magic and
/// `limits.max_ipc_frame_bytes` **before** allocating any payload buffer.
pub fn read_lipc_frame<R: Read>(
    reader: &mut R,
    limits: &ResourceLimits,
) -> Result<Vec<u8>, LumenError> {
    match read_lipc_frame_inner(reader, limits, false, None)? {
        Some(frame) => Ok(frame),
        None => Err(record(
            ErrorTier::High,
            Subsystem::Ipc,
            "IPC_CHANNEL_CLOSED",
            "LIPC stream reached clean EOF",
        )),
    }
}

fn read_lipc_frame_inner<R: Read>(
    reader: &mut R,
    limits: &ResourceLimits,
    allow_clean_eof: bool,
    shutting_down: Option<&AtomicBool>,
) -> Result<Option<Vec<u8>>, LumenError> {
    let is_shutting_down = || shutting_down.is_some_and(|flag| flag.load(Ordering::Acquire));
    let mut header = [0u8; LIPC_HEADER_BYTES];
    let mut header_read = 0usize;

    while header_read < LIPC_HEADER_BYTES {
        match reader.read(&mut header[header_read..]) {
            Ok(0) => {
                if is_shutting_down() {
                    return Ok(None);
                }
                if header_read == 0 {
                    if allow_clean_eof {
                        return Ok(None);
                    }
                    return Err(record(
                        ErrorTier::High,
                        Subsystem::Ipc,
                        "IPC_CHANNEL_CLOSED",
                        "LIPC stream closed at clean EOF",
                    ));
                }
                return Err(record(
                    ErrorTier::High,
                    Subsystem::Ipc,
                    "IPC_CORRUPT_FRAME",
                    "truncated 8-byte LIPC header before EOF",
                ));
            }
            Ok(n) => header_read += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) if is_shutting_down() => return Ok(None),
            Err(err)
                if allow_clean_eof
                    && header_read == 0
                    && matches!(
                        err.kind(),
                        io::ErrorKind::ConnectionReset
                            | io::ErrorKind::ConnectionAborted
                            | io::ErrorKind::BrokenPipe
                            | io::ErrorKind::UnexpectedEof
                    ) =>
            {
                return Ok(None);
            }
            Err(err) => {
                if header_read == 0 {
                    return Err(record(
                        ErrorTier::High,
                        Subsystem::Ipc,
                        "IPC_CHANNEL_CLOSED",
                        format!("failed to read LIPC header: {err}"),
                    ));
                }
                return Err(record(
                    ErrorTier::High,
                    Subsystem::Ipc,
                    "IPC_CORRUPT_FRAME",
                    format!("interrupted LIPC header read: {err}"),
                ));
            }
        }
    }

    if header[0..4] != LIPC_MAGIC {
        return Err(record(
            ErrorTier::High,
            Subsystem::Ipc,
            "IPC_CORRUPT_FRAME",
            "invalid LIPC stream magic bytes",
        ));
    }

    let declared_len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    let Some(total_len) = LIPC_HEADER_BYTES
        .checked_add(declared_len)
        .filter(|&total| total <= limits.max_ipc_frame_bytes)
    else {
        let attempted = LIPC_HEADER_BYTES.saturating_add(declared_len);
        return Err(record(
            ErrorTier::High,
            Subsystem::Ipc,
            "IPC_FRAME_TOO_LARGE",
            format!(
                "LIPC stream frame size {attempted} exceeds max_ipc_frame_bytes {}",
                limits.max_ipc_frame_bytes
            ),
        ));
    };

    let mut frame = vec![0u8; total_len];
    frame[..LIPC_HEADER_BYTES].copy_from_slice(&header);
    if let Err(err) = reader.read_exact(&mut frame[LIPC_HEADER_BYTES..]) {
        if is_shutting_down() {
            return Ok(None);
        }
        return Err(record(
            ErrorTier::High,
            Subsystem::Ipc,
            "IPC_CORRUPT_FRAME",
            format!("truncated or failed LIPC payload read: {err}"),
        ));
    }

    Ok(Some(frame))
}

/// OS-stream-backed bidirectional [`IpcChannel`] preserving strict `LIPC` header validation,
/// `max_ipc_frame_bytes` budgets, and fail-closed disconnect reporting.
pub struct OsIpcChannel<SendMsg, RecvMsg> {
    writer: Mutex<Box<dyn Write + Send>>,
    rx: Mutex<mpsc::Receiver<Result<Vec<u8>, LumenError>>>,
    shutting_down: Arc<AtomicBool>,
    shutdown_hook: Option<Box<dyn FnMut() + Send>>,
    limits: ResourceLimits,
    _marker: PhantomData<fn(SendMsg) -> RecvMsg>,
}

impl<SendMsg, RecvMsg> Drop for OsIpcChannel<SendMsg, RecvMsg> {
    fn drop(&mut self) {
        self.shutting_down.store(true, Ordering::Release);
        if let Some(mut hook) = self.shutdown_hook.take() {
            hook();
        }
    }
}

impl<SendMsg, RecvMsg> OsIpcChannel<SendMsg, RecvMsg> {
    /// Wraps an arbitrary OS stream pair `(reader, writer)` in a bounded [`OsIpcChannel`],
    /// validating incoming `LIPC` frames on a dedicated reader thread before payload allocation.
    #[must_use]
    pub fn from_streams<R, W>(reader: R, writer: W, limits: ResourceLimits) -> Self
    where
        R: Read + Send + 'static,
        W: Write + Send + 'static,
    {
        Self::from_streams_with_shutdown(reader, writer, None, limits)
    }

    /// Wraps a connected TCP loopback socket in an [`OsIpcChannel`], shutting down both socket
    /// halves on drop so peer endpoints observe immediate EOF regardless of cloned handles.
    pub fn from_tcp_stream(stream: TcpStream, limits: ResourceLimits) -> Result<Self, LumenError> {
        let _ = stream.set_nodelay(true);
        let reader = stream.try_clone().map_err(|err| {
            record(
                ErrorTier::Critical,
                Subsystem::Ipc,
                "IPC_OS_PAIR_FAILED",
                format!("failed to clone TCP stream for reader: {err}"),
            )
        })?;
        let shutdown_clone = stream.try_clone().map_err(|err| {
            record(
                ErrorTier::Critical,
                Subsystem::Ipc,
                "IPC_OS_PAIR_FAILED",
                format!("failed to clone TCP stream for shutdown: {err}"),
            )
        })?;
        Ok(Self::from_streams_with_shutdown(
            reader,
            stream,
            Some(Box::new(move || {
                let _ = shutdown_clone.shutdown(Shutdown::Both);
            })),
            limits,
        ))
    }

    /// Wraps a connected Unix domain stream in an [`OsIpcChannel`], shutting down both socket
    /// halves on drop so peer endpoints observe immediate EOF regardless of cloned descriptors.
    #[cfg(unix)]
    pub fn from_unix_stream(
        stream: std::os::unix::net::UnixStream,
        limits: ResourceLimits,
    ) -> Result<Self, LumenError> {
        let reader = stream.try_clone().map_err(|err| {
            record(
                ErrorTier::Critical,
                Subsystem::Ipc,
                "IPC_OS_PAIR_FAILED",
                format!("failed to clone UnixStream for reader: {err}"),
            )
        })?;
        let shutdown_clone = stream.try_clone().map_err(|err| {
            record(
                ErrorTier::Critical,
                Subsystem::Ipc,
                "IPC_OS_PAIR_FAILED",
                format!("failed to clone UnixStream for shutdown: {err}"),
            )
        })?;
        Ok(Self::from_streams_with_shutdown(
            reader,
            stream,
            Some(Box::new(move || {
                let _ = shutdown_clone.shutdown(Shutdown::Both);
            })),
            limits,
        ))
    }

    fn from_streams_with_shutdown<R, W>(
        reader: R,
        writer: W,
        shutdown_hook: Option<Box<dyn FnMut() + Send>>,
        limits: ResourceLimits,
    ) -> Self
    where
        R: Read + Send + 'static,
        W: Write + Send + 'static,
    {
        let (tx, rx) = mpsc::channel();
        let shutting_down = Arc::new(AtomicBool::new(false));
        let reader_shutting_down = Arc::clone(&shutting_down);
        let thread_limits = limits;
        let _ = thread::Builder::new()
            .name("lumen-os-ipc-rx".to_string())
            .spawn(move || {
                let mut reader = reader;
                loop {
                    match read_lipc_frame_inner(
                        &mut reader,
                        &thread_limits,
                        true,
                        Some(&reader_shutting_down),
                    ) {
                        Ok(Some(frame)) => {
                            if tx.send(Ok(frame)).is_err() {
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(err) => {
                            let _ = tx.send(Err(err));
                            break;
                        }
                    }
                }
            });

        Self {
            writer: Mutex::new(Box::new(writer)),
            rx: Mutex::new(rx),
            shutting_down,
            shutdown_hook,
            limits,
            _marker: PhantomData,
        }
    }

    /// Returns the [`ResourceLimits`] enforced by this channel.
    #[must_use]
    pub const fn limits(&self) -> &ResourceLimits {
        &self.limits
    }
}

impl<SendMsg: IpcMessage, RecvMsg: IpcMessage> IpcChannel<SendMsg, RecvMsg>
    for OsIpcChannel<SendMsg, RecvMsg>
{
    fn send(&self, msg: &SendMsg) -> Result<usize, LumenError> {
        let mut guard = self.writer.lock().unwrap_or_else(|p| p.into_inner());
        write_lipc_frame(&mut *guard, msg, &self.limits)
    }

    fn recv(&self) -> Result<RecvMsg, LumenError> {
        let guard = self.rx.lock().unwrap_or_else(|p| p.into_inner());
        let item = guard.recv().map_err(|_| {
            record(
                ErrorTier::High,
                Subsystem::Ipc,
                "IPC_CHANNEL_CLOSED",
                "failed to receive LIPC frame: OS peer disconnected",
            )
        })?;
        drop(guard);
        let frame = item?;
        RecvMsg::decode_ipc(&frame, &self.limits)
    }

    fn try_recv(&self) -> Result<Option<RecvMsg>, LumenError> {
        let guard = self.rx.lock().unwrap_or_else(|p| p.into_inner());
        match guard.try_recv() {
            Ok(item) => {
                drop(guard);
                let frame = item?;
                RecvMsg::decode_ipc(&frame, &self.limits).map(Some)
            }
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => Err(record(
                ErrorTier::High,
                Subsystem::Ipc,
                "IPC_CHANNEL_CLOSED",
                "failed to poll LIPC frame: OS peer disconnected",
            )),
        }
    }
}

/// Bidirectional pair of connected [`OsIpcChannel`] endpoints.
pub type OsIpcPair<A, B> = (OsIpcChannel<A, B>, OsIpcChannel<B, A>);

/// Creates a connected bidirectional pair of [`OsIpcChannel`] endpoints backed by native OS
/// sockets (`UnixStream::pair` on Unix/Linux, loopback `TcpStream` on Windows).
pub fn os_ipc_pair<A: IpcMessage, B: IpcMessage>(
    limits: ResourceLimits,
) -> Result<OsIpcPair<A, B>, LumenError> {
    #[cfg(unix)]
    {
        let (sock_a, sock_b) = std::os::unix::net::UnixStream::pair().map_err(|err| {
            record(
                ErrorTier::Critical,
                Subsystem::Ipc,
                "IPC_OS_PAIR_FAILED",
                format!("failed to create UnixStream IPC pair: {err}"),
            )
        })?;
        Ok((
            OsIpcChannel::from_unix_stream(sock_a, limits)?,
            OsIpcChannel::from_unix_stream(sock_b, limits)?,
        ))
    }

    #[cfg(not(unix))]
    {
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").map_err(|err| {
            record(
                ErrorTier::Critical,
                Subsystem::Ipc,
                "IPC_OS_PAIR_FAILED",
                format!("failed to bind loopback IPC listener: {err}"),
            )
        })?;
        let addr = listener.local_addr().map_err(|err| {
            record(
                ErrorTier::Critical,
                Subsystem::Ipc,
                "IPC_OS_PAIR_FAILED",
                format!("failed to query loopback IPC address: {err}"),
            )
        })?;
        let sock_a = TcpStream::connect(addr).map_err(|err| {
            record(
                ErrorTier::Critical,
                Subsystem::Ipc,
                "IPC_OS_PAIR_FAILED",
                format!("failed to connect loopback IPC pair: {err}"),
            )
        })?;
        let (sock_b, _) = listener.accept().map_err(|err| {
            record(
                ErrorTier::Critical,
                Subsystem::Ipc,
                "IPC_OS_PAIR_FAILED",
                format!("failed to accept loopback IPC pair: {err}"),
            )
        })?;
        Ok((
            OsIpcChannel::from_tcp_stream(sock_a, limits)?,
            OsIpcChannel::from_tcp_stream(sock_b, limits)?,
        ))
    }
}
