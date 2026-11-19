#![forbid(unsafe_code)]

//! Transport-agnostic IPC channel abstraction and validated in-process endpoints.

use std::marker::PhantomData;
use std::sync::{mpsc, Mutex};

use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::ResourceLimits;

use crate::protocol::{
    decode_content_to_host, decode_host_to_content, decode_host_to_net, decode_net_to_host,
    encode_content_to_host, encode_host_to_content, encode_host_to_net, encode_net_to_host,
    ContentToHost, HostToContent, HostToNet, NetToHost,
};

/// Bidirectional typed IPC channel contract.
pub trait IpcChannel<SendMsg, RecvMsg> {
    /// Serializes and sends `msg`, returning the serialized frame size in bytes.
    fn send(&self, msg: &SendMsg) -> Result<usize, LumenError>;

    /// Blocks until the next message arrives, validates its frame, and decodes it.
    fn recv(&self) -> Result<RecvMsg, LumenError>;

    /// Attempts to receive a pending message without blocking.
    fn try_recv(&self) -> Result<Option<RecvMsg>, LumenError>;
}

/// Binary-serializable IPC message contract.
pub trait IpcMessage: Sized {
    /// Encodes `self` into a bounded `LIPC` frame.
    fn encode_ipc(&self, limits: &ResourceLimits) -> Result<Vec<u8>, LumenError>;

    /// Decodes a message from a validated `LIPC` frame.
    fn decode_ipc(frame: &[u8], limits: &ResourceLimits) -> Result<Self, LumenError>;
}

impl IpcMessage for HostToContent {
    fn encode_ipc(&self, limits: &ResourceLimits) -> Result<Vec<u8>, LumenError> {
        encode_host_to_content(self, limits)
    }

    fn decode_ipc(frame: &[u8], limits: &ResourceLimits) -> Result<Self, LumenError> {
        decode_host_to_content(frame, limits)
    }
}

impl IpcMessage for ContentToHost {
    fn encode_ipc(&self, limits: &ResourceLimits) -> Result<Vec<u8>, LumenError> {
        encode_content_to_host(self, limits)
    }

    fn decode_ipc(frame: &[u8], limits: &ResourceLimits) -> Result<Self, LumenError> {
        decode_content_to_host(frame, limits)
    }
}

impl IpcMessage for HostToNet {
    fn encode_ipc(&self, limits: &ResourceLimits) -> Result<Vec<u8>, LumenError> {
        encode_host_to_net(self, limits)
    }

    fn decode_ipc(frame: &[u8], limits: &ResourceLimits) -> Result<Self, LumenError> {
        decode_host_to_net(frame, limits)
    }
}

impl IpcMessage for NetToHost {
    fn encode_ipc(&self, limits: &ResourceLimits) -> Result<Vec<u8>, LumenError> {
        encode_net_to_host(self, limits)
    }

    fn decode_ipc(frame: &[u8], limits: &ResourceLimits) -> Result<Self, LumenError> {
        decode_net_to_host(frame, limits)
    }
}

/// In-memory IPC endpoint backed by `std::sync::mpsc` channels that always serializes
/// and validates `LIPC` frames and [`ResourceLimits`] on both send and receive.
pub struct InProcessEndpoint<SendMsg, RecvMsg> {
    tx: mpsc::Sender<Vec<u8>>,
    rx: Mutex<mpsc::Receiver<Vec<u8>>>,
    limits: ResourceLimits,
    _marker: PhantomData<fn(SendMsg) -> RecvMsg>,
}

impl<SendMsg, RecvMsg> InProcessEndpoint<SendMsg, RecvMsg> {
    /// Constructs an endpoint from raw `mpsc` halves and resource limits.
    #[must_use]
    pub fn new(
        tx: mpsc::Sender<Vec<u8>>,
        rx: mpsc::Receiver<Vec<u8>>,
        limits: ResourceLimits,
    ) -> Self {
        Self {
            tx,
            rx: Mutex::new(rx),
            limits,
            _marker: PhantomData,
        }
    }

    /// Returns the [`ResourceLimits`] enforced by this endpoint.
    #[must_use]
    pub const fn limits(&self) -> &ResourceLimits {
        &self.limits
    }
}

impl<SendMsg: IpcMessage, RecvMsg: IpcMessage> IpcChannel<SendMsg, RecvMsg>
    for InProcessEndpoint<SendMsg, RecvMsg>
{
    fn send(&self, msg: &SendMsg) -> Result<usize, LumenError> {
        let frame = msg.encode_ipc(&self.limits)?;
        let frame_len = frame.len();
        self.tx.send(frame).map_err(|_| {
            record(
                ErrorTier::High,
                Subsystem::Ipc,
                "IPC_CHANNEL_CLOSED",
                "failed to send IPC frame: peer disconnected",
            )
        })?;
        Ok(frame_len)
    }

    fn recv(&self) -> Result<RecvMsg, LumenError> {
        let guard = self.rx.lock().unwrap_or_else(|poison| poison.into_inner());
        let frame = guard.recv().map_err(|_| {
            record(
                ErrorTier::High,
                Subsystem::Ipc,
                "IPC_CHANNEL_CLOSED",
                "failed to receive IPC frame: peer disconnected",
            )
        })?;
        drop(guard);
        RecvMsg::decode_ipc(&frame, &self.limits)
    }

    fn try_recv(&self) -> Result<Option<RecvMsg>, LumenError> {
        let guard = self.rx.lock().unwrap_or_else(|poison| poison.into_inner());
        match guard.try_recv() {
            Ok(frame) => {
                drop(guard);
                RecvMsg::decode_ipc(&frame, &self.limits).map(Some)
            }
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => Err(record(
                ErrorTier::High,
                Subsystem::Ipc,
                "IPC_CHANNEL_CLOSED",
                "failed to poll IPC frame: peer disconnected",
            )),
        }
    }
}

/// Creates a connected pair of bidirectional [`InProcessEndpoint`]s enforcing `limits`.
#[must_use]
pub fn in_process_pair<A: IpcMessage, B: IpcMessage>(
    limits: ResourceLimits,
) -> (InProcessEndpoint<A, B>, InProcessEndpoint<B, A>) {
    let (a_to_b_tx, a_to_b_rx) = mpsc::channel();
    let (b_to_a_tx, b_to_a_rx) = mpsc::channel();
    (
        InProcessEndpoint::new(a_to_b_tx, b_to_a_rx, limits),
        InProcessEndpoint::new(b_to_a_tx, a_to_b_rx, limits),
    )
}
