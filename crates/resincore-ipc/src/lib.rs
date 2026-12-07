//! Typed, validated IPC between the browser, renderer and network roles (phase-3 design §4,
//! §12).
//!
//! - [`codec`]: the wire format's building blocks — [`Encode`]/[`Decode`], length-prefixed
//!   little-endian values, and collections whose limit is part of their type
//!   ([`BoundedVec`], [`BoundedString`]).
//! - [`types`]: values shared by every interface (ids, [`InputEvent`], geometry in 1/64 px).
//! - [`renderer`]: the browser ↔ renderer contract ([`ToRenderer`], [`FromRenderer`]).
//! - [`net`]: the browser ↔ network contract ([`ToNet`], [`FromNet`]).
//! - [`transport`]: frames, the [`Message`] trait, the [`Transport`] trait, the zero-allocation
//!   frame path ([`encode_frame`], [`FrameRef`]), [`Loopback`] (both ends in one process through
//!   real encoding) and [`Channel`] (typed messages over a transport).
//! - [`handshake`]: `Hello`/`Ready` with build ids (§12.2).
//! - [`pipe`]: frames between processes over `resincore-platform`'s `OsPipe` (wave B).
//! - [`state`]: the trusted side's per-channel state machines. A renderer is always treated as
//!   hostile: every message passes [`RendererChannelState::accept`] before the browser acts.
//!
//! This crate has no `unsafe` and depends on no engine crate. OS handles live in
//! `resincore-platform` (used only by [`pipe`]); here a shared-memory region is only a
//! channel-local [`ShmId`].

pub mod codec;
#[doc(hidden)]
pub mod fuzzing;
pub mod handshake;
pub mod net;
pub mod pipe;
pub mod renderer;
pub mod state;
pub mod transport;
pub mod types;

pub use codec::{BoundedString, BoundedVec, Decode, DecodeError, Encode, Reader};
pub use handshake::{HandshakeError, HelloInfo, browser_handshake, renderer_handshake};
pub use net::{FromNet, ToNet};
pub use renderer::{FromRenderer, ToRenderer};
pub use state::{BadMessage, NetChannelState, RendererChannelState, RendererLimits, SendRefused};
pub use transport::{
    Channel, ChannelError, FRAME_HEADER_LEN, Frame, FrameHeader, FrameRef, Interface, Loopback,
    MAX_FRAME_PAYLOAD, Message, Transport, TransportError, decode_frame, encode_frame,
};
pub use types::{
    BodyId, BuildId, Fixed, InputEvent, IpcPoint, IpcRect, Key, Modifiers, MouseButton, NamedKey,
    NavId, RendererId, ReqId, ShmId, TileId,
};

/// Messages larger than this travel as a shared-memory region ([`ShmId`]), not inline
/// (ARCHITECTURE §4.2).
pub const MAX_INLINE_BYTES: usize = 64 * 1024;
