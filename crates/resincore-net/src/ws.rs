//! WebSocket client (RFC 6455) over HTTP/1.1.
//!
//! The protocol pieces are sans-IO and public so they can be fuzzed and
//! reused: [`handshake_request`], [`check_handshake`], [`parse_frame`],
//! [`encode_frame`] and the [`Assembler`] that turns frames into messages.
//! [`WebSocket`] runs them over a connection opened by
//! [`Client::websocket`](crate::Client::websocket): `send` may be called
//! from any thread while another thread waits in `recv` (ADR 0030).
//!
//! No extensions are offered (so `permessage-deflate` is never used and
//! the RSV bits must be zero). Hard limits: [`WsLimits`].

use std::fmt;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

use crate::http1::ResponseHead;
use crate::transport::Transport;
use crate::{Error, Headers};

/// The GUID of RFC 6455 §1.3.
const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
/// Longest control frame payload (RFC 6455 §5.5).
pub const MAX_CONTROL_PAYLOAD: usize = 125;

/// Size limits for received data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WsLimits {
    /// Longest frame payload accepted.
    pub max_frame_size: usize,
    /// Longest message (all fragments together) accepted.
    pub max_message_size: usize,
}

impl Default for WsLimits {
    fn default() -> Self {
        WsLimits {
            max_frame_size: 16 << 20,
            max_message_size: 64 << 20,
        }
    }
}

/// Frame opcodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opcode {
    /// Continuation of a fragmented message.
    Continuation,
    /// Text message (UTF-8).
    Text,
    /// Binary message.
    Binary,
    /// Close.
    Close,
    /// Ping.
    Ping,
    /// Pong.
    Pong,
}

impl Opcode {
    fn from_u8(b: u8) -> Option<Opcode> {
        Some(match b {
            0x0 => Opcode::Continuation,
            0x1 => Opcode::Text,
            0x2 => Opcode::Binary,
            0x8 => Opcode::Close,
            0x9 => Opcode::Ping,
            0xa => Opcode::Pong,
            _ => return None,
        })
    }

    fn as_u8(self) -> u8 {
        match self {
            Opcode::Continuation => 0x0,
            Opcode::Text => 0x1,
            Opcode::Binary => 0x2,
            Opcode::Close => 0x8,
            Opcode::Ping => 0x9,
            Opcode::Pong => 0xa,
        }
    }

    /// Whether this is a control opcode.
    pub fn is_control(self) -> bool {
        matches!(self, Opcode::Close | Opcode::Ping | Opcode::Pong)
    }
}

/// One frame, payload unmasked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    /// `FIN` bit.
    pub fin: bool,
    /// Opcode.
    pub opcode: Opcode,
    /// Payload.
    pub payload: Vec<u8>,
}

/// A close frame's body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloseFrame {
    /// Status code (RFC 6455 §7.4).
    pub code: u16,
    /// Reason, UTF-8.
    pub reason: String,
}

/// A complete message or control frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    /// Text.
    Text(String),
    /// Binary data.
    Binary(Vec<u8>),
    /// Ping (answered automatically by [`WebSocket`]).
    Ping(Vec<u8>),
    /// Pong.
    Pong(Vec<u8>),
    /// Close, with its body if it had one.
    Close(Option<CloseFrame>),
}

/// WebSocket failures.
#[derive(Debug)]
#[non_exhaustive]
pub enum WsError {
    /// The peer broke RFC 6455 (close code 1002).
    Protocol(&'static str),
    /// A text message or close reason is not UTF-8 (close code 1007).
    InvalidUtf8,
    /// A frame or message is over [`WsLimits`] (close code 1009).
    TooBig,
    /// The opening handshake failed.
    Handshake(&'static str),
    /// The connection is closed.
    Closed,
    /// An argument to `send` or `close` is invalid.
    InvalidArgument(&'static str),
    /// Transport failure.
    Io(io::Error),
}

impl WsError {
    /// The close code to send for this error, if it is the peer's fault.
    pub fn close_code(&self) -> Option<u16> {
        match self {
            WsError::Protocol(_) => Some(1002),
            WsError::InvalidUtf8 => Some(1007),
            WsError::TooBig => Some(1009),
            _ => None,
        }
    }
}

impl fmt::Display for WsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WsError::Protocol(m) => write!(f, "WebSocket protocol error: {m}"),
            WsError::InvalidUtf8 => f.write_str("WebSocket text is not UTF-8"),
            WsError::TooBig => f.write_str("WebSocket message too big"),
            WsError::Handshake(m) => write!(f, "WebSocket handshake failed: {m}"),
            WsError::Closed => f.write_str("WebSocket is closed"),
            WsError::InvalidArgument(m) => write!(f, "invalid WebSocket argument: {m}"),
            WsError::Io(e) => write!(f, "WebSocket I/O error: {e}"),
        }
    }
}

impl std::error::Error for WsError {}

// ---------------------------------------------------------------------------
// Framing (RFC 6455 §5)

/// Parse one frame from the front of `buf`. `Ok(None)` = need more bytes.
/// `masked` says whether frames must be masked (client→server) or must not
/// be (server→client, which is what a client receives).
pub fn parse_frame(
    buf: &[u8],
    limits: &WsLimits,
    masked: bool,
) -> Result<Option<(Frame, usize)>, WsError> {
    if buf.len() < 2 {
        return Ok(None);
    }
    let (b0, b1) = (buf[0], buf[1]);
    if b0 & 0x70 != 0 {
        return Err(WsError::Protocol("reserved bits set"));
    }
    let fin = b0 & 0x80 != 0;
    let opcode = Opcode::from_u8(b0 & 0x0f).ok_or(WsError::Protocol("reserved opcode"))?;
    let is_masked = b1 & 0x80 != 0;
    if is_masked != masked {
        return Err(WsError::Protocol(if masked {
            "unmasked client frame"
        } else {
            "masked server frame"
        }));
    }
    let mut pos = 2;
    let len = match b1 & 0x7f {
        126 => {
            let Some(b) = buf.get(2..4) else {
                return Ok(None);
            };
            pos = 4;
            u64::from(u16::from_be_bytes([b[0], b[1]]))
        }
        127 => {
            let Some(b) = buf.get(2..10) else {
                return Ok(None);
            };
            pos = 10;
            let n = u64::from_be_bytes(b.try_into().expect("8 bytes"));
            if n >> 63 != 0 {
                return Err(WsError::Protocol("payload length has the top bit set"));
            }
            n
        }
        n => u64::from(n),
    };
    if opcode.is_control() {
        if !fin {
            return Err(WsError::Protocol("fragmented control frame"));
        }
        if len > MAX_CONTROL_PAYLOAD as u64 {
            return Err(WsError::Protocol("control frame too long"));
        }
    }
    if len > limits.max_frame_size as u64 {
        return Err(WsError::TooBig);
    }
    let len = len as usize;
    let mask = if masked {
        let Some(m) = buf.get(pos..pos + 4) else {
            return Ok(None);
        };
        pos += 4;
        Some([m[0], m[1], m[2], m[3]])
    } else {
        None
    };
    let Some(data) = buf.get(pos..pos + len) else {
        return Ok(None);
    };
    let mut payload = data.to_vec();
    if let Some(m) = mask {
        apply_mask(&mut payload, m);
    }
    Ok(Some((
        Frame {
            fin,
            opcode,
            payload,
        },
        pos + len,
    )))
}

fn apply_mask(data: &mut [u8], mask: [u8; 4]) {
    for (i, b) in data.iter_mut().enumerate() {
        *b ^= mask[i % 4];
    }
}

/// Append a frame. Clients pass a fresh random `mask` for every frame.
pub fn encode_frame(
    out: &mut Vec<u8>,
    fin: bool,
    opcode: Opcode,
    payload: &[u8],
    mask: Option<[u8; 4]>,
) {
    out.push(if fin { 0x80 } else { 0 } | opcode.as_u8());
    let m = if mask.is_some() { 0x80 } else { 0 };
    match payload.len() {
        n @ 0..=125 => out.push(m | n as u8),
        n @ 126..=0xffff => {
            out.push(m | 126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            out.push(m | 127);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    match mask {
        Some(k) => {
            out.extend_from_slice(&k);
            let start = out.len();
            out.extend_from_slice(payload);
            apply_mask(&mut out[start..], k);
        }
        None => out.extend_from_slice(payload),
    }
}

/// Whether `code` may appear in a close frame on the wire (RFC 6455 §7.4).
pub fn is_valid_close_code(code: u16) -> bool {
    matches!(code, 1000..=1003 | 1007..=1014 | 3000..=4999)
}

/// Parse a close frame body.
pub fn parse_close(payload: &[u8]) -> Result<Option<CloseFrame>, WsError> {
    match payload {
        [] => Ok(None),
        [_] => Err(WsError::Protocol("close body of one byte")),
        [a, b, reason @ ..] => {
            let code = u16::from_be_bytes([*a, *b]);
            if !is_valid_close_code(code) {
                return Err(WsError::Protocol("invalid close code"));
            }
            let reason = std::str::from_utf8(reason).map_err(|_| WsError::InvalidUtf8)?;
            Ok(Some(CloseFrame {
                code,
                reason: reason.to_owned(),
            }))
        }
    }
}

/// Turns frames into messages: checks fragmentation rules, sizes and UTF-8.
#[derive(Debug)]
pub struct Assembler {
    limits: WsLimits,
    partial: Option<(Opcode, Vec<u8>)>,
}

impl Assembler {
    /// An assembler with these limits.
    pub fn new(limits: WsLimits) -> Assembler {
        Assembler {
            limits,
            partial: None,
        }
    }

    /// Add a frame; returns a message when one is complete. Control frames
    /// come back at once, even in the middle of a fragmented message.
    pub fn push(&mut self, frame: Frame) -> Result<Option<Message>, WsError> {
        match frame.opcode {
            Opcode::Ping => return Ok(Some(Message::Ping(frame.payload))),
            Opcode::Pong => return Ok(Some(Message::Pong(frame.payload))),
            Opcode::Close => return parse_close(&frame.payload).map(|c| Some(Message::Close(c))),
            Opcode::Text | Opcode::Binary => {
                if self.partial.is_some() {
                    return Err(WsError::Protocol("new message inside a fragmented one"));
                }
                if frame.payload.len() > self.limits.max_message_size {
                    return Err(WsError::TooBig);
                }
                self.partial = Some((frame.opcode, frame.payload));
            }
            Opcode::Continuation => {
                let Some((_, buf)) = &mut self.partial else {
                    return Err(WsError::Protocol("continuation without a message"));
                };
                if buf.len() + frame.payload.len() > self.limits.max_message_size {
                    return Err(WsError::TooBig);
                }
                buf.extend_from_slice(&frame.payload);
            }
        }
        if !frame.fin {
            return Ok(None);
        }
        let (op, data) = self.partial.take().expect("set above");
        Ok(Some(if op == Opcode::Text {
            Message::Text(String::from_utf8(data).map_err(|_| WsError::InvalidUtf8)?)
        } else {
            Message::Binary(data)
        }))
    }
}

// ---------------------------------------------------------------------------
// Opening handshake (RFC 6455 §4)

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The `Sec-WebSocket-Accept` value expected for `key`.
pub fn accept_key(key: &str) -> String {
    base64(&crate::sha1::sha1(format!("{key}{GUID}").as_bytes()))
}

/// A `Sec-WebSocket-Key` from 16 random bytes.
pub fn new_key(random: [u8; 16]) -> String {
    base64(&random)
}

/// Fields the handshake sets itself; callers may not.
const RESERVED: &[&str] = &[
    "host",
    "upgrade",
    "connection",
    "content-length",
    "transfer-encoding",
    "sec-websocket-key",
    "sec-websocket-version",
    "sec-websocket-extensions",
    "sec-websocket-protocol",
    "sec-websocket-accept",
];

/// Whether `p` is a valid subprotocol name (an RFC 9110 token).
fn is_token(p: &str) -> bool {
    !p.is_empty() && p.bytes().all(crate::http1::is_tchar)
}

/// Serialize the opening handshake request.
pub fn handshake_request(
    host_header: &str,
    target: &str,
    key: &str,
    protocols: &[&str],
    user_agent: &str,
    extra: &Headers,
) -> Result<Vec<u8>, WsError> {
    let mut seen: Vec<&str> = Vec::new();
    for p in protocols {
        if !is_token(p) || seen.iter().any(|s| s.eq_ignore_ascii_case(p)) {
            return Err(WsError::InvalidArgument("invalid or repeated subprotocol"));
        }
        seen.push(p);
    }
    let mut h = format!(
        "GET {target} HTTP/1.1\r\nHost: {host_header}\r\nUpgrade: websocket\r\n\
         Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\
         User-Agent: {user_agent}\r\n"
    );
    if !protocols.is_empty() {
        h.push_str(&format!(
            "Sec-WebSocket-Protocol: {}\r\n",
            protocols.join(", ")
        ));
    }
    for (n, v) in extra.iter() {
        if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(n)) {
            return Err(WsError::InvalidArgument("reserved handshake header"));
        }
        h.push_str(&format!("{n}: {v}\r\n"));
    }
    h.push_str("\r\n");
    Ok(h.into_bytes())
}

/// Check the server's handshake response; returns the chosen subprotocol
/// (empty if none).
pub fn check_handshake(
    head: &ResponseHead,
    key: &str,
    protocols: &[&str],
) -> Result<String, WsError> {
    if head.status != 101 {
        return Err(WsError::Handshake("status is not 101"));
    }
    let h = &head.headers;
    if !h
        .get("upgrade")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("websocket"))
    {
        return Err(WsError::Handshake("missing Upgrade: websocket"));
    }
    if !h.get_all("connection").any(|v| {
        v.split(',')
            .any(|t| t.trim().eq_ignore_ascii_case("upgrade"))
    }) {
        return Err(WsError::Handshake("missing Connection: Upgrade"));
    }
    if h.get("sec-websocket-accept").map(str::trim) != Some(accept_key(key).as_str()) {
        return Err(WsError::Handshake("wrong Sec-WebSocket-Accept"));
    }
    if h.contains("sec-websocket-extensions") {
        return Err(WsError::Handshake("extension not offered"));
    }
    let mut chosen = h.get_all("sec-websocket-protocol");
    match (chosen.next(), chosen.next()) {
        (None, _) => Ok(String::new()),
        (Some(p), None) if protocols.contains(&p.trim()) => Ok(p.trim().to_owned()),
        _ => Err(WsError::Handshake("subprotocol not offered")),
    }
}

// ---------------------------------------------------------------------------
// Blocking socket

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct ReadState {
    buf: Vec<u8>,
    asm: Assembler,
}

/// An open WebSocket (see the module documentation).
pub struct WebSocket {
    transport: Transport,
    read: Mutex<ReadState>,
    /// Serializes frames so fragments of two messages never interleave.
    write: Mutex<()>,
    close_sent: AtomicBool,
    close_received: AtomicBool,
    protocol: String,
    limits: WsLimits,
}

impl fmt::Debug for WebSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebSocket")
            .field("protocol", &self.protocol)
            .field("close_sent", &self.close_sent)
            .field("close_received", &self.close_received)
            .finish_non_exhaustive()
    }
}

impl WebSocket {
    /// `leftover` holds bytes read past the handshake response.
    pub(crate) fn new(
        transport: Transport,
        leftover: Vec<u8>,
        protocol: String,
        limits: WsLimits,
    ) -> WebSocket {
        WebSocket {
            transport,
            read: Mutex::new(ReadState {
                buf: leftover,
                asm: Assembler::new(limits),
            }),
            write: Mutex::new(()),
            close_sent: AtomicBool::new(false),
            close_received: AtomicBool::new(false),
            protocol,
            limits,
        }
    }

    /// The subprotocol the server chose (empty if none).
    pub fn protocol(&self) -> &str {
        &self.protocol
    }

    /// The limits for received data.
    pub fn limits(&self) -> WsLimits {
        self.limits
    }

    fn send_frame(&self, opcode: Opcode, payload: &[u8]) -> Result<(), WsError> {
        let _w = lock(&self.write);
        if self.close_sent.load(Ordering::SeqCst) {
            return Err(WsError::Closed);
        }
        let mut mask = [0u8; 4];
        crate::conn::random(&mut mask).map_err(|_| WsError::Io(io::Error::other("no random")))?;
        let mut out = Vec::with_capacity(payload.len() + 14);
        encode_frame(&mut out, true, opcode, payload, Some(mask));
        if opcode == Opcode::Close {
            self.close_sent.store(true, Ordering::SeqCst);
        }
        self.transport.write_all(&out).map_err(WsError::Io)
    }

    /// Send a text message.
    pub fn send_text(&self, text: &str) -> Result<(), WsError> {
        self.send_frame(Opcode::Text, text.as_bytes())
    }

    /// Send a binary message.
    pub fn send_binary(&self, data: &[u8]) -> Result<(), WsError> {
        self.send_frame(Opcode::Binary, data)
    }

    /// Send a ping (at most 125 bytes).
    pub fn send_ping(&self, data: &[u8]) -> Result<(), WsError> {
        if data.len() > MAX_CONTROL_PAYLOAD {
            return Err(WsError::InvalidArgument("ping longer than 125 bytes"));
        }
        self.send_frame(Opcode::Ping, data)
    }

    /// Start the closing handshake. `code` must be 1000 or 3000–4999 and
    /// `reason` at most 123 bytes (the WHATWG `close()` rules). Keep calling
    /// [`recv`](WebSocket::recv) until it returns the server's close.
    pub fn close(&self, code: Option<u16>, reason: &str) -> Result<(), WsError> {
        if code.is_some_and(|c| c != 1000 && !(3000..=4999).contains(&c)) {
            return Err(WsError::InvalidArgument("close code"));
        }
        if reason.len() > 123 {
            return Err(WsError::InvalidArgument(
                "close reason longer than 123 bytes",
            ));
        }
        if code.is_none() && !reason.is_empty() {
            return Err(WsError::InvalidArgument("close reason without a code"));
        }
        let mut body = Vec::new();
        if let Some(c) = code {
            body.extend_from_slice(&c.to_be_bytes());
            body.extend_from_slice(reason.as_bytes());
        }
        match self.send_frame(Opcode::Close, &body) {
            Err(WsError::Closed) => Ok(()),
            other => other,
        }
    }

    /// Close the connection at once, without the closing handshake.
    pub fn abort(&self) {
        self.close_sent.store(true, Ordering::SeqCst);
        self.transport.shutdown();
    }

    /// Wait for the next text or binary message, or the server's close.
    /// Pings are answered and pongs dropped here. After the close (or an
    /// error) every call returns [`WsError::Closed`].
    pub fn recv(&self) -> Result<Message, WsError> {
        if self.close_received.load(Ordering::SeqCst) {
            return Err(WsError::Closed);
        }
        let mut rs = lock(&self.read);
        loop {
            let parsed = parse_frame(&rs.buf, &self.limits, false);
            let frame = match parsed {
                Ok(Some((frame, n))) => {
                    rs.buf.drain(..n);
                    frame
                }
                Ok(None) => {
                    let mut tmp = [0u8; 16 * 1024];
                    match self.transport.read(&mut tmp) {
                        Ok(0) => return Err(self.fail_closed()),
                        Ok(n) => rs.buf.extend_from_slice(&tmp[..n]),
                        Err(e) => {
                            self.fail_closed();
                            return Err(WsError::Io(e));
                        }
                    }
                    continue;
                }
                Err(e) => return Err(self.fail(e)),
            };
            match rs.asm.push(frame) {
                Ok(None) => {}
                Ok(Some(Message::Ping(p))) => {
                    // A failed pong surfaces on the next read or send.
                    let _ = self.send_frame(Opcode::Pong, &p);
                }
                Ok(Some(Message::Pong(_))) => {}
                Ok(Some(Message::Close(c))) => {
                    self.close_received.store(true, Ordering::SeqCst);
                    let echo = c
                        .as_ref()
                        .map(|c| c.code.to_be_bytes().to_vec())
                        .unwrap_or_default();
                    let _ = self.send_frame(Opcode::Close, &echo);
                    self.transport.shutdown();
                    return Ok(Message::Close(c));
                }
                Ok(Some(m)) => return Ok(m),
                Err(e) => return Err(self.fail(e)),
            }
        }
    }

    /// The peer broke the protocol: send the matching close and drop the
    /// connection (RFC 6455 §7.1.7).
    fn fail(&self, e: WsError) -> WsError {
        if let Some(code) = e.close_code() {
            let _ = self.send_frame(Opcode::Close, &code.to_be_bytes());
        }
        self.close_received.store(true, Ordering::SeqCst);
        self.transport.shutdown();
        e
    }

    fn fail_closed(&self) -> WsError {
        self.close_received.store(true, Ordering::SeqCst);
        self.close_sent.store(true, Ordering::SeqCst);
        self.transport.shutdown();
        WsError::Closed
    }
}

impl Drop for WebSocket {
    fn drop(&mut self) {
        self.transport.shutdown();
    }
}

/// Map a handshake failure to the client error type.
pub(crate) fn handshake_error(e: WsError) -> Error {
    match e {
        WsError::Handshake(m) | WsError::Protocol(m) => Error::Protocol(m),
        WsError::InvalidArgument(_) => Error::InvalidHeader,
        WsError::Io(e) => Error::Io(e),
        _ => Error::Protocol("WebSocket handshake failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> WsLimits {
        WsLimits {
            max_frame_size: 1000,
            max_message_size: 2000,
        }
    }

    fn frame(fin: bool, op: Opcode, payload: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        encode_frame(&mut v, fin, op, payload, None);
        v
    }

    #[test]
    fn rfc6455_handshake_example() {
        // RFC 6455 §1.3.
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
    }

    #[test]
    fn rfc6455_5_7_examples() {
        // Single-frame unmasked text "Hello".
        let (f, n) = parse_frame(
            &[0x81, 0x05, 0x48, 0x65, 0x6c, 0x6c, 0x6f],
            &limits(),
            false,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            (f.fin, f.opcode, f.payload.as_slice(), n),
            (true, Opcode::Text, &b"Hello"[..], 7)
        );
        // Single-frame masked text "Hello".
        let masked = [
            0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58,
        ];
        let (f, _) = parse_frame(&masked, &limits(), true).unwrap().unwrap();
        assert_eq!(f.payload, b"Hello");
        let mut enc = Vec::new();
        encode_frame(
            &mut enc,
            true,
            Opcode::Text,
            b"Hello",
            Some([0x37, 0xfa, 0x21, 0x3d]),
        );
        assert_eq!(enc, masked);
        // Fragmented "Hel" + "lo".
        let mut a = Assembler::new(limits());
        let (f1, _) = parse_frame(&[0x01, 0x03, 0x48, 0x65, 0x6c], &limits(), false)
            .unwrap()
            .unwrap();
        let (f2, _) = parse_frame(&[0x80, 0x02, 0x6c, 0x6f], &limits(), false)
            .unwrap()
            .unwrap();
        assert_eq!(a.push(f1).unwrap(), None);
        assert_eq!(a.push(f2).unwrap(), Some(Message::Text("Hello".into())));
        // 256-byte and 64 KiB binary lengths.
        for len in [256usize, 65_536] {
            let mut l = limits();
            l.max_frame_size = 70_000;
            let enc = frame(true, Opcode::Binary, &vec![7; len]);
            assert_eq!(enc[1], if len == 256 { 126 } else { 127 });
            let (f, n) = parse_frame(&enc, &l, false).unwrap().unwrap();
            assert_eq!((f.payload.len(), n), (len, enc.len()));
        }
    }

    #[test]
    fn incomplete_frames_wait() {
        let enc = frame(true, Opcode::Binary, &[1; 300]);
        for n in 0..enc.len() {
            assert!(
                parse_frame(&enc[..n], &limits(), false).unwrap().is_none(),
                "{n}"
            );
        }
    }

    #[test]
    fn frame_rules() {
        let l = limits();
        let bad = |b: &[u8], masked: bool| parse_frame(b, &l, masked).unwrap_err();
        assert!(
            matches!(bad(&[0xc1, 0x00], false), WsError::Protocol(_)),
            "RSV1"
        );
        assert!(
            matches!(bad(&[0x83, 0x00], false), WsError::Protocol(_)),
            "opcode 3"
        );
        assert!(
            matches!(bad(&[0x8b, 0x00], false), WsError::Protocol(_)),
            "opcode 0xb"
        );
        assert!(
            matches!(bad(&[0x09, 0x00], false), WsError::Protocol(_)),
            "fragmented ping"
        );
        assert!(
            matches!(bad(&[0x89, 0x7e, 0, 126], false), WsError::Protocol(_)),
            "long ping"
        );
        assert!(
            matches!(bad(&[0x81, 0x80, 0, 0, 0, 0], false), WsError::Protocol(_)),
            "masked from server"
        );
        assert!(
            matches!(bad(&[0x81, 0x00], true), WsError::Protocol(_)),
            "unmasked from client"
        );
        assert!(matches!(
            bad(&[0x82, 0x7e, 0x03, 0xe9], false),
            WsError::TooBig
        ));
        let mut huge = vec![0x82, 0x7f];
        huge.extend_from_slice(&u64::MAX.to_be_bytes());
        assert!(matches!(bad(&huge, false), WsError::Protocol(_)));
    }

    #[test]
    fn assembler_rules() {
        let f = |fin, op, p: &[u8]| Frame {
            fin,
            opcode: op,
            payload: p.to_vec(),
        };
        let mut a = Assembler::new(limits());
        assert!(matches!(
            a.push(f(true, Opcode::Continuation, b"x")),
            Err(WsError::Protocol(_))
        ));
        assert_eq!(a.push(f(false, Opcode::Binary, b"a")).unwrap(), None);
        assert_eq!(
            a.push(f(true, Opcode::Ping, b"p")).unwrap(),
            Some(Message::Ping(b"p".to_vec())),
            "control frames interleave"
        );
        assert!(matches!(
            a.push(f(true, Opcode::Text, b"b")),
            Err(WsError::Protocol(_))
        ));
        let mut a = Assembler::new(limits());
        assert!(matches!(
            a.push(f(true, Opcode::Text, &[0xff])),
            Err(WsError::InvalidUtf8)
        ));
        // UTF-8 split across fragments is fine.
        let mut a = Assembler::new(limits());
        a.push(f(false, Opcode::Text, &[0xe0, 0xb8])).unwrap();
        assert_eq!(
            a.push(f(true, Opcode::Continuation, &[0x81])).unwrap(),
            Some(Message::Text("\u{e01}".into()))
        );
        let mut a = Assembler::new(limits());
        a.push(f(false, Opcode::Binary, &[0; 1000])).unwrap();
        a.push(f(false, Opcode::Continuation, &[0; 1000])).unwrap();
        assert!(matches!(
            a.push(f(true, Opcode::Continuation, &[0; 1])),
            Err(WsError::TooBig)
        ));
    }

    #[test]
    fn close_bodies() {
        assert_eq!(parse_close(&[]).unwrap(), None);
        assert!(parse_close(&[3]).is_err());
        assert_eq!(
            parse_close(&[0x03, 0xe8, b'o', b'k']).unwrap(),
            Some(CloseFrame {
                code: 1000,
                reason: "ok".into()
            })
        );
        for code in [0u16, 999, 1004, 1005, 1006, 1015, 1016, 2999, 5000] {
            assert!(parse_close(&code.to_be_bytes()).is_err(), "{code}");
        }
        for code in [1000u16, 1001, 1002, 1003, 1007, 1011, 3000, 4999] {
            assert!(parse_close(&code.to_be_bytes()).is_ok(), "{code}");
        }
        assert!(matches!(
            parse_close(&[0x03, 0xe8, 0xff]),
            Err(WsError::InvalidUtf8)
        ));
    }

    fn response(fields: &[(&str, &str)], status: u16) -> ResponseHead {
        let mut headers = Headers::new();
        for (n, v) in fields {
            headers.push(n, v).unwrap();
        }
        ResponseHead {
            minor_version: 1,
            status,
            reason: String::new(),
            headers,
        }
    }

    #[test]
    fn handshake_checks() {
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let good = [
            ("Upgrade", "WebSocket"),
            ("Connection", "keep-alive, Upgrade"),
            ("Sec-WebSocket-Accept", "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
        ];
        assert_eq!(
            check_handshake(&response(&good, 101), key, &[]).unwrap(),
            ""
        );
        assert!(check_handshake(&response(&good, 200), key, &[]).is_err());
        let mut wrong = good;
        wrong[2].1 = "AAAA";
        assert!(check_handshake(&response(&wrong, 101), key, &[]).is_err());
        let mut no_conn = good;
        no_conn[1].1 = "keep-alive";
        assert!(check_handshake(&response(&no_conn, 101), key, &[]).is_err());
        let mut proto = good.to_vec();
        proto.push(("Sec-WebSocket-Protocol", "chat"));
        assert_eq!(
            check_handshake(&response(&proto, 101), key, &["chat", "x"]).unwrap(),
            "chat"
        );
        assert!(check_handshake(&response(&proto, 101), key, &["x"]).is_err());
        let mut ext = good.to_vec();
        ext.push(("Sec-WebSocket-Extensions", "permessage-deflate"));
        assert!(check_handshake(&response(&ext, 101), key, &[]).is_err());
    }

    #[test]
    fn handshake_request_shape() {
        let mut extra = Headers::new();
        extra.push("Origin", "https://example.com").unwrap();
        let r = handshake_request("example.com", "/chat?x=1", "k==", &["a", "b"], "UA", &extra)
            .unwrap();
        let r = String::from_utf8(r).unwrap();
        assert!(r.starts_with("GET /chat?x=1 HTTP/1.1\r\nHost: example.com\r\n"));
        assert!(r.contains("Sec-WebSocket-Version: 13\r\n"));
        assert!(r.contains("Sec-WebSocket-Protocol: a, b\r\n"));
        assert!(r.contains("Origin: https://example.com\r\n"));
        assert!(r.ends_with("\r\n\r\n"));
        assert!(handshake_request("h", "/", "k", &["a", "A"], "UA", &Headers::new()).is_err());
        assert!(handshake_request("h", "/", "k", &["a b"], "UA", &Headers::new()).is_err());
        let mut bad = Headers::new();
        bad.push("Sec-WebSocket-Key", "x").unwrap();
        assert!(handshake_request("h", "/", "k", &[], "UA", &bad).is_err());
    }
}
