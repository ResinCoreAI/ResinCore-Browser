//! The channel handshake (phase-3 design §12.2): the browser sends `Hello` with its build id,
//! the renderer answers `Ready` with its own, and either side closes the channel if they
//! differ. The build id is the SHA-256 of the running executable; computing it is the
//! platform layer's job, this module only compares.

use std::fmt;

use crate::codec::{BoundedString, DecodeError};
use crate::renderer::{FromRenderer, ToRenderer};
use crate::state::{BUILD_MISMATCH, BadMessage, RendererChannelState, SendRefused};
use crate::transport::{Channel, ChannelError, Transport, TransportError};
use crate::types::{BuildId, RendererId};

/// Why a handshake failed. Any of these closes the channel.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum HandshakeError {
    /// The transport failed.
    Transport(TransportError),
    /// The first message did not decode.
    Decode(DecodeError),
    /// The two ends run different builds.
    BuildMismatch,
    /// The first message was not `Hello` (renderer side).
    NotHello,
    /// The browser side's message was refused by its own channel state (a browser bug).
    Refused(SendRefused),
    /// The renderer's answer was a bad message.
    BadMessage(BadMessage),
}

impl fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(e) => write!(f, "handshake: {e}"),
            Self::Decode(e) => write!(f, "handshake: {e}"),
            Self::BuildMismatch => f.write_str("handshake: build ids differ"),
            Self::NotHello => f.write_str("handshake: first message is not Hello"),
            Self::Refused(e) => write!(f, "handshake: {e}"),
            Self::BadMessage(e) => write!(f, "handshake: {e}"),
        }
    }
}

impl std::error::Error for HandshakeError {}

impl From<ChannelError> for HandshakeError {
    fn from(e: ChannelError) -> Self {
        match e {
            ChannelError::Transport(t) => HandshakeError::Transport(t),
            ChannelError::Decode(d) => HandshakeError::Decode(d),
        }
    }
}

/// What the renderer learns from `Hello`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HelloInfo {
    /// This renderer's id.
    pub renderer: RendererId,
    /// The site it is locked to, if any.
    pub site: Option<BoundedString<512>>,
}

/// Browser side: sends `hello` (which must be [`ToRenderer::Hello`]), then waits for `Ready`
/// and checks it through `state`. Blocks until the renderer answers.
pub fn browser_handshake<T: Transport>(
    channel: &mut Channel<T>,
    state: &mut RendererChannelState,
    hello: &ToRenderer,
) -> Result<(), HandshakeError> {
    if !matches!(hello, ToRenderer::Hello { .. }) {
        return Err(HandshakeError::NotHello);
    }
    state.note_sent(hello).map_err(HandshakeError::Refused)?;
    channel.send(hello).map_err(HandshakeError::Transport)?;
    let ready = channel.recv::<FromRenderer>()?;
    match state.accept(&ready) {
        Ok(()) => Ok(()),
        Err(BadMessage::WrongState(BUILD_MISMATCH)) => Err(HandshakeError::BuildMismatch),
        Err(e) => Err(HandshakeError::BadMessage(e)),
    }
}

/// Renderer side: waits for `Hello`, answers `Ready` with `ours` (also on a mismatch, so the
/// browser can log both ids), and fails if the builds differ.
pub fn renderer_handshake<T: Transport>(
    channel: &mut Channel<T>,
    ours: BuildId,
) -> Result<HelloInfo, HandshakeError> {
    let ToRenderer::Hello {
        build,
        renderer,
        site,
    } = channel.recv::<ToRenderer>()?
    else {
        return Err(HandshakeError::NotHello);
    };
    channel
        .send(&FromRenderer::Ready { build: ours })
        .map_err(HandshakeError::Transport)?;
    if build != ours {
        return Err(HandshakeError::BuildMismatch);
    }
    Ok(HelloInfo { renderer, site })
}
