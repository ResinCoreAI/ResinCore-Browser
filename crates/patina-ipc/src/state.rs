//! Trusted-side state machines (phase-3 design §12.3). The browser calls
//! [`RendererChannelState::accept`] on every message from a renderer before acting on it; an
//! error means the renderer is killed (wave B) or its tab shows the crash page (wave A).

use std::fmt;

use crate::renderer::FromRenderer;

/// Why a message from a renderer was rejected. Never repaired: the renderer is treated as
/// compromised.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum BadMessage {
    /// The bytes did not decode.
    Decode(crate::codec::DecodeError),
    /// The message is not allowed in the channel's current state (for example a commit for a
    /// navigation the browser never sent).
    WrongState(&'static str),
    /// The message names a resource the channel does not own (tile, request, body).
    NotOwned(&'static str),
    /// The message reaches outside the renderer's site lock.
    SiteLock,
    /// A quota was exceeded (message rate, pending requests, shared memory).
    Quota(&'static str),
}

impl fmt::Display for BadMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Decode(e) => write!(f, "undecodable message: {e}"),
            Self::WrongState(w) => write!(f, "message not allowed now: {w}"),
            Self::NotOwned(w) => write!(f, "resource not owned by this renderer: {w}"),
            Self::SiteLock => f.write_str("outside the renderer's site lock"),
            Self::Quota(w) => write!(f, "quota exceeded: {w}"),
        }
    }
}

impl std::error::Error for BadMessage {}

/// Browser-side view of one renderer channel. P0 stub: accepts everything after `Ready`;
/// WP-IP adds navigation, tile, request and site-lock tracking.
#[derive(Clone, Debug, Default)]
pub struct RendererChannelState {
    ready: bool,
}

impl RendererChannelState {
    /// A channel that has not yet received `Ready`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Checks `msg` against the channel state and updates it.
    pub fn accept(&mut self, msg: &FromRenderer) -> Result<(), BadMessage> {
        match (self.ready, msg) {
            (false, FromRenderer::Ready { .. }) => {
                self.ready = true;
                Ok(())
            }
            (false, _) => Err(BadMessage::WrongState("message before Ready")),
            (true, FromRenderer::Ready { .. }) => Err(BadMessage::WrongState("second Ready")),
            (true, _) => Ok(()),
        }
    }
}
