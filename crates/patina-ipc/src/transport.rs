//! Frames and transports (phase-3 design §12.1, §12.4).
//!
//! A frame is `u32 length | u16 interface | u16 message id | payload`. [`Transport`] moves
//! frames; the `Loopback` implementation (WP-IP) runs both ends in one process and still
//! passes every message through encode/decode, so wave B only swaps the transport.

use std::fmt;

/// Largest payload of one frame (ARCHITECTURE §4.2).
pub const MAX_FRAME_PAYLOAD: usize = 1 << 20;

/// Which interface a frame belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u16)]
pub enum Interface {
    /// Browser ↔ renderer.
    Renderer = 1,
    /// Browser ↔ network.
    Net = 2,
}

/// One framed message.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Frame {
    /// Interface.
    pub interface: Interface,
    /// Message id within the interface.
    pub message: u16,
    /// Encoded message body (≤ [`MAX_FRAME_PAYLOAD`]).
    pub payload: Vec<u8>,
}

/// Why a transport operation failed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TransportError {
    /// The other end closed the channel or died.
    Closed,
    /// A frame was malformed or too large (a bad message).
    BadFrame,
    /// The OS refused the operation.
    Os,
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Closed => "channel closed",
            Self::BadFrame => "malformed frame",
            Self::Os => "operating system error",
        })
    }
}

impl std::error::Error for TransportError {}

/// Moves frames between two ends of a channel.
pub trait Transport: Send {
    /// Sends one frame.
    fn send(&mut self, frame: &Frame) -> Result<(), TransportError>;
    /// Blocks until a frame arrives.
    fn recv(&mut self) -> Result<Frame, TransportError>;
    /// Returns a frame if one is ready, without blocking.
    fn try_recv(&mut self) -> Result<Option<Frame>, TransportError>;
}
