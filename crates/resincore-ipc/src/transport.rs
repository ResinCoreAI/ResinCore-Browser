//! Frames and transports (phase-3 design §12.1, §12.4).
//!
//! A frame on the wire is `u32 length | u16 interface | u16 message id | payload`, all
//! little-endian, where `length` counts the payload bytes only (≤ [`MAX_FRAME_PAYLOAD`]).
//! [`Transport`] moves frames; [`Loopback`] runs both ends in one process and still passes
//! every frame through its byte form, so wave B only swaps the transport. [`Channel`] puts
//! typed messages ([`Message`]) on top of any transport.
//!
//! Zero-allocation path: [`encode_frame`] writes a whole frame into a buffer the caller reuses,
//! [`FrameRef::parse`] borrows the payload out of received bytes, and
//! [`Message::decode_payload`] allocates only for strings and vectors the message carries.

use std::fmt;
use std::sync::mpsc;

use crate::codec::DecodeError;

/// Largest payload of one frame (ARCHITECTURE §4.2).
pub const MAX_FRAME_PAYLOAD: usize = 1 << 20;

/// Bytes before the payload: length, interface, message id.
pub const FRAME_HEADER_LEN: usize = 8;

/// Which interface a frame belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u16)]
pub enum Interface {
    /// Browser ↔ renderer.
    Renderer = 1,
    /// Browser ↔ network.
    Net = 2,
}

impl Interface {
    /// The interface with wire number `n`.
    pub fn from_u16(n: u16) -> Option<Interface> {
        match n {
            1 => Some(Interface::Renderer),
            2 => Some(Interface::Net),
            _ => None,
        }
    }

    /// Wire number.
    pub fn as_u16(self) -> u16 {
        self as u16
    }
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

/// A frame header read from the wire: what a stream reader needs before the payload.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FrameHeader {
    /// Payload length (already checked against [`MAX_FRAME_PAYLOAD`]).
    pub len: usize,
    /// Interface.
    pub interface: Interface,
    /// Message id within the interface.
    pub message: u16,
}

impl FrameHeader {
    /// Parses and checks the eight header bytes.
    pub fn parse(h: [u8; FRAME_HEADER_LEN]) -> Result<FrameHeader, DecodeError> {
        let [l0, l1, l2, l3, i0, i1, m0, m1] = h;
        let len = usize::try_from(u32::from_le_bytes([l0, l1, l2, l3]))
            .map_err(|_| DecodeError::TooLong)?;
        if len > MAX_FRAME_PAYLOAD {
            return Err(DecodeError::TooLong);
        }
        let iface = u16::from_le_bytes([i0, i1]);
        let interface = Interface::from_u16(iface).ok_or(DecodeError::BadTag(iface))?;
        Ok(FrameHeader {
            len,
            interface,
            message: u16::from_le_bytes([m0, m1]),
        })
    }

    /// The eight header bytes. `len` must already be ≤ [`MAX_FRAME_PAYLOAD`].
    pub fn to_bytes(self) -> [u8; FRAME_HEADER_LEN] {
        let len = u32::try_from(self.len).unwrap_or(u32::MAX).to_le_bytes();
        let i = self.interface.as_u16().to_le_bytes();
        let m = self.message.to_le_bytes();
        [len[0], len[1], len[2], len[3], i[0], i[1], m[0], m[1]]
    }
}

/// A frame borrowed from received bytes; parsing it allocates nothing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FrameRef<'a> {
    /// Interface.
    pub interface: Interface,
    /// Message id within the interface.
    pub message: u16,
    /// Encoded message body.
    pub payload: &'a [u8],
}

impl<'a> FrameRef<'a> {
    /// Parses `wire` as exactly one frame: a short buffer is [`DecodeError::Truncated`],
    /// bytes after the payload are [`DecodeError::TrailingBytes`].
    pub fn parse(wire: &'a [u8]) -> Result<FrameRef<'a>, DecodeError> {
        let (head, payload) = wire
            .split_first_chunk::<FRAME_HEADER_LEN>()
            .ok_or(DecodeError::Truncated)?;
        let h = FrameHeader::parse(*head)?;
        match payload.len().cmp(&h.len) {
            std::cmp::Ordering::Less => Err(DecodeError::Truncated),
            std::cmp::Ordering::Greater => Err(DecodeError::TrailingBytes),
            std::cmp::Ordering::Equal => Ok(FrameRef {
                interface: h.interface,
                message: h.message,
                payload,
            }),
        }
    }

    /// Decodes the payload as `M`; a frame of another interface is
    /// [`DecodeError::BadTag`] with the interface number.
    pub fn message<M: Message>(&self) -> Result<M, DecodeError> {
        if self.interface != M::INTERFACE {
            return Err(DecodeError::BadTag(self.interface.as_u16()));
        }
        M::decode_payload(self.message, self.payload)
    }

    /// Copies the payload into an owned [`Frame`].
    pub fn to_frame(&self) -> Frame {
        Frame {
            interface: self.interface,
            message: self.message,
            payload: self.payload.to_vec(),
        }
    }
}

impl Frame {
    /// Encodes `msg` into a new frame. Fails with [`TransportError::BadFrame`] if the payload
    /// would exceed [`MAX_FRAME_PAYLOAD`].
    pub fn from_message<M: Message>(msg: &M) -> Result<Frame, TransportError> {
        let mut f = Frame {
            interface: M::INTERFACE,
            message: 0,
            payload: Vec::new(),
        };
        f.set_message(msg)?;
        Ok(f)
    }

    /// Replaces this frame's contents with `msg`, reusing the payload buffer. On error the
    /// payload is left empty.
    pub fn set_message<M: Message>(&mut self, msg: &M) -> Result<(), TransportError> {
        self.interface = M::INTERFACE;
        self.message = msg.message_id();
        self.payload.clear();
        msg.encode_payload(&mut self.payload);
        if self.payload.len() > MAX_FRAME_PAYLOAD {
            self.payload.clear();
            return Err(TransportError::BadFrame);
        }
        Ok(())
    }

    /// Decodes the payload as `M` (see [`FrameRef::message`]).
    pub fn message<M: Message>(&self) -> Result<M, DecodeError> {
        if self.payload.len() > MAX_FRAME_PAYLOAD {
            return Err(DecodeError::TooLong);
        }
        self.view().message()
    }

    /// Borrows this frame.
    pub fn view(&self) -> FrameRef<'_> {
        FrameRef {
            interface: self.interface,
            message: self.message,
            payload: &self.payload,
        }
    }

    /// Writes the wire form (header + payload) into `out`, replacing its contents and reusing
    /// its capacity.
    pub fn encode_into(&self, out: &mut Vec<u8>) -> Result<(), TransportError> {
        out.clear();
        if self.payload.len() > MAX_FRAME_PAYLOAD {
            return Err(TransportError::BadFrame);
        }
        let h = FrameHeader {
            len: self.payload.len(),
            interface: self.interface,
            message: self.message,
        };
        out.extend_from_slice(&h.to_bytes());
        out.extend_from_slice(&self.payload);
        Ok(())
    }

    /// Parses exactly one frame from its wire form (see [`FrameRef::parse`]).
    pub fn decode(wire: &[u8]) -> Result<Frame, DecodeError> {
        FrameRef::parse(wire).map(|f| f.to_frame())
    }
}

/// A message enum of one interface direction. The frame's message id is the variant's tag;
/// the payload is the variant's fields (design §12.1).
pub trait Message: Sized {
    /// The interface whose frames carry this message.
    const INTERFACE: Interface;
    /// The frame message id of this variant.
    fn message_id(&self) -> u16;
    /// Appends the payload (the variant's fields) to `out`.
    fn encode_payload(&self, out: &mut Vec<u8>);
    /// Decodes a whole payload for message id `id`. Unknown ids are [`DecodeError::BadTag`],
    /// leftover bytes [`DecodeError::TrailingBytes`].
    fn decode_payload(id: u16, payload: &[u8]) -> Result<Self, DecodeError>;
}

/// Implements [`Message`] for an enum that `wire_enum!` gave a `u16` tag.
macro_rules! impl_message {
    ($ty:ty, $iface:expr) => {
        impl $crate::transport::Message for $ty {
            const INTERFACE: $crate::transport::Interface = $iface;

            fn message_id(&self) -> u16 {
                self.wire_tag()
            }

            fn encode_payload(&self, out: &mut Vec<u8>) {
                self.encode_fields(out);
            }

            fn decode_payload(id: u16, payload: &[u8]) -> Result<Self, $crate::codec::DecodeError> {
                let mut r = $crate::codec::Reader::new(payload);
                let msg = Self::decode_fields(id, &mut r)?;
                r.finish()?;
                Ok(msg)
            }
        }
    };
}

pub(crate) use impl_message;

/// Encodes `msg` as one whole frame (header + payload) into `out`, replacing its contents.
/// Once `out` has grown to the largest frame sent, this allocates nothing. Fails with
/// [`TransportError::BadFrame`] (and leaves `out` empty) if the payload would exceed
/// [`MAX_FRAME_PAYLOAD`].
pub fn encode_frame<M: Message>(msg: &M, out: &mut Vec<u8>) -> Result<(), TransportError> {
    out.clear();
    out.extend_from_slice(&[0; FRAME_HEADER_LEN]);
    msg.encode_payload(out);
    let len = out.len() - FRAME_HEADER_LEN;
    if len > MAX_FRAME_PAYLOAD {
        out.clear();
        return Err(TransportError::BadFrame);
    }
    let h = FrameHeader {
        len,
        interface: M::INTERFACE,
        message: msg.message_id(),
    };
    if let Some(head) = out.first_chunk_mut::<FRAME_HEADER_LEN>() {
        *head = h.to_bytes();
    }
    Ok(())
}

/// Decodes one whole frame (header + payload) as `M`. Every framing problem is a
/// [`DecodeError`], so from a renderer it is a bad message like any other.
pub fn decode_frame<M: Message>(wire: &[u8]) -> Result<M, DecodeError> {
    FrameRef::parse(wire)?.message()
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

/// One end of an in-process channel (design §12.4, wave A). Each frame is written to its wire
/// bytes on [`send`](Transport::send) and parsed back, with every framing check, on receive.
/// Dropping one end makes the other's receive return [`TransportError::Closed`] once the
/// frames already queued are read.
pub struct Loopback {
    tx: mpsc::Sender<Vec<u8>>,
    rx: mpsc::Receiver<Vec<u8>>,
}

impl Loopback {
    /// Two connected ends: what one sends, the other receives, in order.
    pub fn pair() -> (Loopback, Loopback) {
        let (a_tx, b_rx) = mpsc::channel();
        let (b_tx, a_rx) = mpsc::channel();
        (
            Loopback { tx: a_tx, rx: a_rx },
            Loopback { tx: b_tx, rx: b_rx },
        )
    }

    /// Sends raw wire bytes as they are, without checking them: lets tests play a hostile
    /// peer that writes malformed frames.
    pub fn send_raw(&mut self, wire: Vec<u8>) -> Result<(), TransportError> {
        self.tx.send(wire).map_err(|_| TransportError::Closed)
    }

    fn parse(wire: &[u8]) -> Result<Frame, TransportError> {
        Frame::decode(wire).map_err(|_| TransportError::BadFrame)
    }
}

impl fmt::Debug for Loopback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Loopback")
    }
}

impl Transport for Loopback {
    fn send(&mut self, frame: &Frame) -> Result<(), TransportError> {
        let mut wire = Vec::with_capacity(FRAME_HEADER_LEN + frame.payload.len());
        frame.encode_into(&mut wire)?;
        self.send_raw(wire)
    }

    fn recv(&mut self) -> Result<Frame, TransportError> {
        let wire = self.rx.recv().map_err(|_| TransportError::Closed)?;
        Self::parse(&wire)
    }

    fn try_recv(&mut self) -> Result<Option<Frame>, TransportError> {
        match self.rx.try_recv() {
            Ok(wire) => Self::parse(&wire).map(Some),
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => Err(TransportError::Closed),
        }
    }
}

/// Why a typed receive failed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChannelError {
    /// The transport failed (closed, malformed frame, OS error).
    Transport(TransportError),
    /// The frame arrived but its payload did not decode as the expected message.
    Decode(DecodeError),
}

impl fmt::Display for ChannelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(e) => e.fmt(f),
            Self::Decode(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for ChannelError {}

impl From<TransportError> for ChannelError {
    fn from(e: TransportError) -> Self {
        ChannelError::Transport(e)
    }
}

impl From<DecodeError> for ChannelError {
    fn from(e: DecodeError) -> Self {
        ChannelError::Decode(e)
    }
}

/// Typed messages over a [`Transport`]: every send encodes, every receive decodes. The
/// outgoing frame buffer is reused between sends.
pub struct Channel<T> {
    transport: T,
    out: Frame,
}

impl<T: Transport> Channel<T> {
    /// Wraps `transport`.
    pub fn new(transport: T) -> Channel<T> {
        Channel {
            transport,
            out: Frame {
                interface: Interface::Renderer,
                message: 0,
                payload: Vec::new(),
            },
        }
    }

    /// Encodes and sends `msg`.
    pub fn send<M: Message>(&mut self, msg: &M) -> Result<(), TransportError> {
        self.out.set_message(msg)?;
        self.transport.send(&self.out)
    }

    /// Blocks until a frame arrives and decodes it as `M`.
    pub fn recv<M: Message>(&mut self) -> Result<M, ChannelError> {
        let frame = self.transport.recv()?;
        Ok(frame.message()?)
    }

    /// Receives and decodes a frame if one is ready.
    pub fn try_recv<M: Message>(&mut self) -> Result<Option<M>, ChannelError> {
        match self.transport.try_recv()? {
            Some(frame) => Ok(Some(frame.message()?)),
            None => Ok(None),
        }
    }

    /// Receives a frame without decoding it (for a caller that validates it itself, e.g.
    /// with [`RendererChannelState::accept_frame`](crate::RendererChannelState::accept_frame)).
    pub fn recv_frame(&mut self) -> Result<Frame, TransportError> {
        self.transport.recv()
    }

    /// The transport.
    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    /// Unwraps the transport.
    pub fn into_inner(self) -> T {
        self.transport
    }
}

impl<T> fmt::Debug for Channel<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Channel")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::{FromRenderer, ToRenderer};
    use crate::types::{IpcPoint, Lifecycle};

    #[test]
    fn header_layout() {
        let mut out = Vec::new();
        assert_eq!(encode_frame(&ToRenderer::Shutdown, &mut out), Ok(()));
        assert_eq!(out, [0, 0, 0, 0, 1, 0, 17, 0]);
        assert_eq!(
            encode_frame(&ToRenderer::SetLifecycle(Lifecycle::Frozen), &mut out),
            Ok(())
        );
        assert_eq!(out, [1, 0, 0, 0, 1, 0, 12, 0, 2]);
        assert_eq!(
            decode_frame::<ToRenderer>(&out),
            Ok(ToRenderer::SetLifecycle(Lifecycle::Frozen))
        );
    }

    #[test]
    fn framing_errors() {
        let mut out = Vec::new();
        assert_eq!(
            encode_frame(&ToRenderer::ScrollTo(IpcPoint { x: 1, y: 2 }), &mut out),
            Ok(())
        );
        // Short header, short payload, extra byte.
        assert_eq!(FrameRef::parse(&out[..7]), Err(DecodeError::Truncated));
        assert_eq!(
            FrameRef::parse(&out[..out.len() - 1]),
            Err(DecodeError::Truncated)
        );
        let mut long = out.clone();
        long.push(0);
        assert_eq!(FrameRef::parse(&long), Err(DecodeError::TrailingBytes));
        // Unknown interface; wrong interface for the message type; unknown message id.
        let mut bad = out.clone();
        bad[4] = 9;
        assert_eq!(FrameRef::parse(&bad), Err(DecodeError::BadTag(9)));
        let mut net = out.clone();
        net[4] = 2;
        assert_eq!(
            decode_frame::<ToRenderer>(&net),
            Err(DecodeError::BadTag(2))
        );
        let mut id = out.clone();
        id[6] = 0;
        assert_eq!(decode_frame::<ToRenderer>(&id), Err(DecodeError::BadTag(0)));
        // Declared length above the limit, without the bytes.
        let huge = FrameHeader {
            len: 0,
            interface: Interface::Renderer,
            message: 1,
        }
        .to_bytes();
        let mut h = huge;
        h[..4].copy_from_slice(&((MAX_FRAME_PAYLOAD as u32) + 1).to_le_bytes());
        assert_eq!(FrameHeader::parse(h), Err(DecodeError::TooLong));
        h[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(FrameHeader::parse(h), Err(DecodeError::TooLong));
    }

    #[test]
    fn oversized_payload_is_refused_on_send() {
        let big = crate::codec::BoundedString::<{ 1 << 20 }>::new("x".repeat(1 << 20))
            .unwrap_or_default();
        let msg = ToRenderer::Edit(crate::types::EditCommand::Paste(big));
        let mut out = Vec::new();
        assert_eq!(encode_frame(&msg, &mut out), Err(TransportError::BadFrame));
        assert!(out.is_empty());
        assert_eq!(Frame::from_message(&msg), Err(TransportError::BadFrame));
    }

    #[test]
    fn loopback_moves_frames_in_order_and_reports_close() {
        let (a, b) = Loopback::pair();
        let mut a = Channel::new(a);
        let mut b = Channel::new(b);
        assert_eq!(b.try_recv::<ToRenderer>(), Ok(None));
        for i in 0..3 {
            let msg = ToRenderer::ScrollTo(IpcPoint { x: i, y: -i });
            assert_eq!(a.send(&msg), Ok(()));
        }
        for i in 0..3 {
            assert_eq!(
                b.recv::<ToRenderer>(),
                Ok(ToRenderer::ScrollTo(IpcPoint { x: i, y: -i }))
            );
        }
        let ready = FromRenderer::CursorChanged(crate::types::CursorKind::Text);
        assert_eq!(b.send(&ready), Ok(()));
        assert_eq!(a.try_recv::<FromRenderer>(), Ok(Some(ready)));
        // A malformed frame from a hostile peer is a bad frame, not a panic.
        assert_eq!(b.transport_mut().send_raw(vec![1, 2, 3]), Ok(()));
        assert_eq!(
            a.recv::<FromRenderer>(),
            Err(ChannelError::Transport(TransportError::BadFrame))
        );
        // A frame of the right interface whose payload is garbage is a decode error.
        assert_eq!(
            b.transport_mut().send_raw(vec![1, 0, 0, 0, 1, 0, 7, 0, 99]),
            Ok(())
        );
        assert_eq!(
            a.recv::<FromRenderer>(),
            Err(ChannelError::Decode(DecodeError::BadTag(99)))
        );
        drop(b);
        assert_eq!(
            a.recv::<FromRenderer>(),
            Err(ChannelError::Transport(TransportError::Closed))
        );
        assert_eq!(a.send(&ToRenderer::Shutdown), Err(TransportError::Closed));
    }

    #[test]
    fn loopback_works_across_threads() {
        let (a, b) = Loopback::pair();
        let worker = std::thread::spawn(move || {
            let mut b = Channel::new(b);
            let mut n = 0;
            while let Ok(ToRenderer::ScrollTo(p)) = b.recv::<ToRenderer>() {
                n += p.x;
                if b.send(&FromRenderer::FindResult {
                    matches: 0,
                    current: 0,
                })
                .is_err()
                {
                    break;
                }
            }
            n
        });
        let mut a = Channel::new(a);
        for i in 1..=10 {
            assert_eq!(
                a.send(&ToRenderer::ScrollTo(IpcPoint { x: i, y: 0 })),
                Ok(())
            );
            assert!(a.recv::<FromRenderer>().is_ok());
        }
        assert_eq!(a.send(&ToRenderer::Shutdown), Ok(()));
        drop(a);
        assert_eq!(worker.join().ok(), Some(55));
    }
}
