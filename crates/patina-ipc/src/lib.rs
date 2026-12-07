//! Typed, validated IPC between the browser, renderer and network roles (phase-3 design §4,
//! §12).
//!
//! - [`codec`]: the wire format's building blocks — [`Encode`]/[`Decode`], length-prefixed
//!   little-endian values, and collections whose limit is part of their type
//!   ([`BoundedVec`], [`BoundedString`]).
//! - [`types`]: values shared by every interface (ids, [`InputEvent`], geometry in 1/64 px).
//! - [`renderer`]: the browser ↔ renderer contract ([`ToRenderer`], [`FromRenderer`]).
//! - [`net`]: the browser ↔ network contract ([`ToNet`], [`FromNet`]).
//! - [`transport`]: frames and the [`Transport`] trait; [`Loopback`](transport::Loopback) runs
//!   both ends in one process through real encoding.
//! - [`state`]: the trusted side's per-channel state machines. A renderer is always treated as
//!   hostile: every message passes [`RendererChannelState::accept`] before the browser acts.
//!
//! This crate has no `unsafe` and depends on no engine crate. OS handles live in
//! `patina-platform`; here a shared-memory region is only a channel-local [`ShmId`].
//!
//! P0 status: types are fixed; encoding of the message enums, the loopback transport and the
//! state machines are filled in by WP-IP.

pub mod codec;
pub mod net;
pub mod renderer;
pub mod state;
pub mod transport;
pub mod types;

pub use codec::{BoundedString, BoundedVec, Decode, DecodeError, Encode, Reader};
pub use net::{FromNet, ToNet};
pub use renderer::{FromRenderer, ToRenderer};
pub use state::{BadMessage, RendererChannelState};
pub use transport::{Frame, Interface, MAX_FRAME_PAYLOAD, Transport, TransportError};
pub use types::{
    BodyId, BuildId, Fixed, InputEvent, IpcPoint, IpcRect, Key, Modifiers, MouseButton, NamedKey,
    NavId, RendererId, ReqId, ShmId, TileId,
};

/// Messages larger than this travel as a shared-memory region ([`ShmId`]), not inline
/// (ARCHITECTURE §4.2).
pub const MAX_INLINE_BYTES: usize = 64 * 1024;
