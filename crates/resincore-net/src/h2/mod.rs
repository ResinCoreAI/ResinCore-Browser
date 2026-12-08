//! HTTP/2 (RFC 9113) with HPACK (RFC 7541), client side.
//!
//! - [`frame`]: the frame codec, sans-IO.
//! - [`hpack`]: header compression.
//! - [`Connection`]: one client connection as a sans-IO state machine
//!   (streams, flow control, settings, limits).
//! - The blocking driver that runs a [`Connection`] over TLS for
//!   [`Client`](crate::Client) lives in `client.rs` (ADR 0030).
//!
//! HTTP/2 is used only over TLS with ALPN `h2`; anything else (including
//! cleartext `http`) stays on HTTP/1.1. Server push is disabled.

pub(crate) mod client;
mod conn;
pub mod frame;
pub mod hpack;

pub use conn::{
    Config, ConnError, Connection, PREFACE, Poll, RequestHead, ResponseHead, SendError, StreamError,
};

#[cfg(test)]
mod tests_e2e;
