//! HTTP/2 frame codec (RFC 9113 §4 and §6), sans-IO.
//!
//! [`decode`] parses one frame from the front of a byte slice and checks
//! every rule that can be checked from the frame alone: lengths, flags,
//! padding, stream identifier 0 or not, and setting values. Rules that need
//! connection state (stream states, flow-control windows) are checked by
//! [`Connection`](super::Connection). Nothing here allocates; payload fields
//! borrow from the input.

use std::fmt;

/// Length of the fixed frame header.
pub const HEADER_LEN: usize = 9;
/// The initial and smallest `SETTINGS_MAX_FRAME_SIZE` (RFC 9113 §6.5.2).
pub const DEFAULT_MAX_FRAME_SIZE: u32 = 16_384;
/// The largest legal `SETTINGS_MAX_FRAME_SIZE`.
pub const MAX_MAX_FRAME_SIZE: u32 = (1 << 24) - 1;
/// The largest flow-control window (RFC 9113 §6.9.1).
pub const MAX_WINDOW: u32 = (1 << 31) - 1;
/// The initial flow-control window of a stream and of the connection.
pub const DEFAULT_WINDOW: u32 = 65_535;

/// Frame type codes.
pub mod kind {
    /// `DATA`
    pub const DATA: u8 = 0x0;
    /// `HEADERS`
    pub const HEADERS: u8 = 0x1;
    /// `PRIORITY` (deprecated by RFC 9113, still parsed)
    pub const PRIORITY: u8 = 0x2;
    /// `RST_STREAM`
    pub const RST_STREAM: u8 = 0x3;
    /// `SETTINGS`
    pub const SETTINGS: u8 = 0x4;
    /// `PUSH_PROMISE`
    pub const PUSH_PROMISE: u8 = 0x5;
    /// `PING`
    pub const PING: u8 = 0x6;
    /// `GOAWAY`
    pub const GOAWAY: u8 = 0x7;
    /// `WINDOW_UPDATE`
    pub const WINDOW_UPDATE: u8 = 0x8;
    /// `CONTINUATION`
    pub const CONTINUATION: u8 = 0x9;
}

/// Frame flags.
pub mod flag {
    /// `END_STREAM` (`DATA`, `HEADERS`)
    pub const END_STREAM: u8 = 0x1;
    /// `ACK` (`SETTINGS`, `PING`)
    pub const ACK: u8 = 0x1;
    /// `END_HEADERS` (`HEADERS`, `PUSH_PROMISE`, `CONTINUATION`)
    pub const END_HEADERS: u8 = 0x4;
    /// `PADDED` (`DATA`, `HEADERS`, `PUSH_PROMISE`)
    pub const PADDED: u8 = 0x8;
    /// `PRIORITY` (`HEADERS`)
    pub const PRIORITY: u8 = 0x20;
}

/// Setting identifiers (RFC 9113 §6.5.2).
pub mod setting {
    /// `SETTINGS_HEADER_TABLE_SIZE`
    pub const HEADER_TABLE_SIZE: u16 = 0x1;
    /// `SETTINGS_ENABLE_PUSH`
    pub const ENABLE_PUSH: u16 = 0x2;
    /// `SETTINGS_MAX_CONCURRENT_STREAMS`
    pub const MAX_CONCURRENT_STREAMS: u16 = 0x3;
    /// `SETTINGS_INITIAL_WINDOW_SIZE`
    pub const INITIAL_WINDOW_SIZE: u16 = 0x4;
    /// `SETTINGS_MAX_FRAME_SIZE`
    pub const MAX_FRAME_SIZE: u16 = 0x5;
    /// `SETTINGS_MAX_HEADER_LIST_SIZE`
    pub const MAX_HEADER_LIST_SIZE: u16 = 0x6;
}

/// An HTTP/2 error code (RFC 9113 §7). Unknown codes are kept as they are.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ErrorCode(pub u32);

impl ErrorCode {
    /// `NO_ERROR`
    pub const NO_ERROR: ErrorCode = ErrorCode(0x0);
    /// `PROTOCOL_ERROR`
    pub const PROTOCOL_ERROR: ErrorCode = ErrorCode(0x1);
    /// `INTERNAL_ERROR`
    pub const INTERNAL_ERROR: ErrorCode = ErrorCode(0x2);
    /// `FLOW_CONTROL_ERROR`
    pub const FLOW_CONTROL_ERROR: ErrorCode = ErrorCode(0x3);
    /// `SETTINGS_TIMEOUT`
    pub const SETTINGS_TIMEOUT: ErrorCode = ErrorCode(0x4);
    /// `STREAM_CLOSED`
    pub const STREAM_CLOSED: ErrorCode = ErrorCode(0x5);
    /// `FRAME_SIZE_ERROR`
    pub const FRAME_SIZE_ERROR: ErrorCode = ErrorCode(0x6);
    /// `REFUSED_STREAM`
    pub const REFUSED_STREAM: ErrorCode = ErrorCode(0x7);
    /// `CANCEL`
    pub const CANCEL: ErrorCode = ErrorCode(0x8);
    /// `COMPRESSION_ERROR`
    pub const COMPRESSION_ERROR: ErrorCode = ErrorCode(0x9);
    /// `CONNECT_ERROR`
    pub const CONNECT_ERROR: ErrorCode = ErrorCode(0xa);
    /// `ENHANCE_YOUR_CALM`
    pub const ENHANCE_YOUR_CALM: ErrorCode = ErrorCode(0xb);
    /// `INADEQUATE_SECURITY`
    pub const INADEQUATE_SECURITY: ErrorCode = ErrorCode(0xc);
    /// `HTTP_1_1_REQUIRED`
    pub const HTTP_1_1_REQUIRED: ErrorCode = ErrorCode(0xd);

    fn name(self) -> Option<&'static str> {
        Some(match self.0 {
            0x0 => "NO_ERROR",
            0x1 => "PROTOCOL_ERROR",
            0x2 => "INTERNAL_ERROR",
            0x3 => "FLOW_CONTROL_ERROR",
            0x4 => "SETTINGS_TIMEOUT",
            0x5 => "STREAM_CLOSED",
            0x6 => "FRAME_SIZE_ERROR",
            0x7 => "REFUSED_STREAM",
            0x8 => "CANCEL",
            0x9 => "COMPRESSION_ERROR",
            0xa => "CONNECT_ERROR",
            0xb => "ENHANCE_YOUR_CALM",
            0xc => "INADEQUATE_SECURITY",
            0xd => "HTTP_1_1_REQUIRED",
            _ => return None,
        })
    }
}

impl fmt::Debug for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.name() {
            Some(n) => f.write_str(n),
            None => write!(f, "ErrorCode({:#x})", self.0),
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

/// A frame that breaks a rule. Which kind of error it is decides whether
/// the whole connection or one stream is torn down (RFC 9113 §5.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameError {
    /// A connection error: send `GOAWAY` with this code and close.
    Connection(ErrorCode, &'static str),
    /// A stream error: send `RST_STREAM` with this code on the stream. The
    /// frame has been consumed (`consumed` bytes).
    Stream {
        /// The stream.
        stream_id: u32,
        /// The code.
        code: ErrorCode,
        /// What was wrong.
        reason: &'static str,
        /// Bytes of input the bad frame occupied.
        consumed: usize,
    },
}

/// Priority fields of `HEADERS` and `PRIORITY` (parsed, otherwise ignored).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Priority {
    /// Whether the dependency is exclusive.
    pub exclusive: bool,
    /// The stream depended on.
    pub dependency: u32,
    /// Weight minus one.
    pub weight: u8,
}

/// One frame, borrowing its payload from the input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame<'a> {
    /// `DATA`
    Data {
        /// Stream.
        stream_id: u32,
        /// `END_STREAM` flag.
        end_stream: bool,
        /// Payload without padding.
        data: &'a [u8],
        /// Whole payload length, padding included: what flow control counts.
        flow_len: u32,
    },
    /// `HEADERS`
    Headers {
        /// Stream.
        stream_id: u32,
        /// `END_STREAM` flag.
        end_stream: bool,
        /// `END_HEADERS` flag.
        end_headers: bool,
        /// Priority fields, if the `PRIORITY` flag was set.
        priority: Option<Priority>,
        /// Field block fragment.
        fragment: &'a [u8],
    },
    /// `PRIORITY`
    Priority {
        /// Stream.
        stream_id: u32,
        /// The fields.
        priority: Priority,
    },
    /// `RST_STREAM`
    RstStream {
        /// Stream.
        stream_id: u32,
        /// The code.
        code: ErrorCode,
    },
    /// `SETTINGS` (values already checked)
    Settings {
        /// `ACK` flag (then `params` is empty).
        ack: bool,
        /// The parameters.
        params: Settings<'a>,
    },
    /// `PUSH_PROMISE`
    PushPromise {
        /// Stream the promise is sent on.
        stream_id: u32,
        /// The promised stream.
        promised_id: u32,
        /// `END_HEADERS` flag.
        end_headers: bool,
        /// Field block fragment.
        fragment: &'a [u8],
    },
    /// `PING`
    Ping {
        /// `ACK` flag.
        ack: bool,
        /// Opaque data.
        payload: [u8; 8],
    },
    /// `GOAWAY`
    GoAway {
        /// Last stream the peer processed or may process.
        last_stream_id: u32,
        /// The code.
        code: ErrorCode,
        /// Additional debug data.
        debug: &'a [u8],
    },
    /// `WINDOW_UPDATE` (increment already checked to be non-zero)
    WindowUpdate {
        /// Stream, or 0 for the connection.
        stream_id: u32,
        /// Window size increment, 1..=2^31-1.
        increment: u32,
    },
    /// `CONTINUATION`
    Continuation {
        /// Stream.
        stream_id: u32,
        /// `END_HEADERS` flag.
        end_headers: bool,
        /// Field block fragment.
        fragment: &'a [u8],
    },
    /// A frame of an unknown type (RFC 9113 §5.5: ignored).
    Unknown {
        /// Type code.
        kind: u8,
        /// Stream.
        stream_id: u32,
    },
}

/// The parameters of a `SETTINGS` frame, in order.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Settings<'a>(&'a [u8]);

impl fmt::Debug for Settings<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl<'a> Settings<'a> {
    /// `(identifier, value)` pairs, unknown identifiers included.
    pub fn iter(&self) -> impl Iterator<Item = (u16, u32)> + 'a {
        self.0
            .chunks_exact(6)
            .map(|c| (u16::from_be_bytes([c[0], c[1]]), be32(&c[2..6])))
    }

    /// Number of parameters.
    pub fn len(&self) -> usize {
        self.0.len() / 6
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The fixed 9-byte frame header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    /// Payload length.
    pub length: u32,
    /// Type code.
    pub kind: u8,
    /// Flags.
    pub flags: u8,
    /// Stream identifier (the reserved bit cleared).
    pub stream_id: u32,
}

impl FrameHeader {
    /// Parse the first 9 bytes of `buf`, if there are that many.
    pub fn parse(buf: &[u8]) -> Option<FrameHeader> {
        let h = buf.get(..HEADER_LEN)?;
        Some(FrameHeader {
            length: u32::from_be_bytes([0, h[0], h[1], h[2]]),
            kind: h[3],
            flags: h[4],
            stream_id: be32(&h[5..9]) & MAX_WINDOW,
        })
    }

    /// Append the 9 bytes of this header to `out`.
    pub fn write(&self, out: &mut Vec<u8>) {
        debug_assert!(self.length <= MAX_MAX_FRAME_SIZE);
        out.extend_from_slice(&self.length.to_be_bytes()[1..]);
        out.push(self.kind);
        out.push(self.flags);
        out.extend_from_slice(&(self.stream_id & MAX_WINDOW).to_be_bytes());
    }
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn conn(code: ErrorCode, reason: &'static str) -> FrameError {
    FrameError::Connection(code, reason)
}

/// Remove padding from a `PADDED` payload.
fn unpad(payload: &[u8], padded: bool) -> Result<&[u8], FrameError> {
    if !padded {
        return Ok(payload);
    }
    let (&pad, rest) = payload.split_first().ok_or(conn(
        ErrorCode::FRAME_SIZE_ERROR,
        "padded frame without pad length",
    ))?;
    // RFC 9113 §6.1: padding as long as the payload or longer is a
    // connection error.
    let pad = usize::from(pad);
    if pad > rest.len() {
        return Err(conn(ErrorCode::PROTOCOL_ERROR, "padding exceeds payload"));
    }
    Ok(&rest[..rest.len() - pad])
}

fn priority_fields(b: &[u8]) -> Priority {
    let dep = be32(&b[..4]);
    Priority {
        exclusive: dep & 0x8000_0000 != 0,
        dependency: dep & MAX_WINDOW,
        weight: b[4],
    }
}

/// Decode the frame at the front of `buf`.
///
/// Returns `Ok(None)` when `buf` does not hold a whole frame yet, otherwise
/// the frame and the number of bytes it occupied. A frame longer than
/// `max_frame_size` (our `SETTINGS_MAX_FRAME_SIZE`) is a connection
/// `FRAME_SIZE_ERROR` as soon as its header arrives, so a peer cannot make
/// us buffer more than one maximum-size frame.
pub fn decode(buf: &[u8], max_frame_size: u32) -> Result<Option<(Frame<'_>, usize)>, FrameError> {
    let Some(h) = FrameHeader::parse(buf) else {
        return Ok(None);
    };
    if h.length > max_frame_size {
        return Err(conn(
            ErrorCode::FRAME_SIZE_ERROR,
            "frame exceeds SETTINGS_MAX_FRAME_SIZE",
        ));
    }
    let total = HEADER_LEN + h.length as usize;
    let Some(payload) = buf.get(HEADER_LEN..total) else {
        return Ok(None);
    };
    let sid = h.stream_id;
    let f = h.flags;
    let stream_err = |code, reason| FrameError::Stream {
        stream_id: sid,
        code,
        reason,
        consumed: total,
    };
    let need_stream = || {
        if sid == 0 {
            Err(conn(ErrorCode::PROTOCOL_ERROR, "frame requires a stream"))
        } else {
            Ok(())
        }
    };
    let need_conn = || {
        if sid != 0 {
            Err(conn(ErrorCode::PROTOCOL_ERROR, "frame must be on stream 0"))
        } else {
            Ok(())
        }
    };
    let frame = match h.kind {
        kind::DATA => {
            need_stream()?;
            let data = unpad(payload, f & flag::PADDED != 0)?;
            Frame::Data {
                stream_id: sid,
                end_stream: f & flag::END_STREAM != 0,
                data,
                flow_len: h.length,
            }
        }
        kind::HEADERS => {
            need_stream()?;
            let mut block = unpad(payload, f & flag::PADDED != 0)?;
            let priority = if f & flag::PRIORITY != 0 {
                if block.len() < 5 {
                    return Err(conn(ErrorCode::FRAME_SIZE_ERROR, "HEADERS too short"));
                }
                let p = priority_fields(block);
                block = &block[5..];
                Some(p)
            } else {
                None
            };
            if priority.is_some_and(|p| p.dependency == sid) {
                return Err(stream_err(
                    ErrorCode::PROTOCOL_ERROR,
                    "stream depends on itself",
                ));
            }
            Frame::Headers {
                stream_id: sid,
                end_stream: f & flag::END_STREAM != 0,
                end_headers: f & flag::END_HEADERS != 0,
                priority,
                fragment: block,
            }
        }
        kind::PRIORITY => {
            need_stream()?;
            if payload.len() != 5 {
                return Err(stream_err(ErrorCode::FRAME_SIZE_ERROR, "PRIORITY length"));
            }
            let p = priority_fields(payload);
            if p.dependency == sid {
                return Err(stream_err(
                    ErrorCode::PROTOCOL_ERROR,
                    "stream depends on itself",
                ));
            }
            Frame::Priority {
                stream_id: sid,
                priority: p,
            }
        }
        kind::RST_STREAM => {
            need_stream()?;
            if payload.len() != 4 {
                return Err(conn(ErrorCode::FRAME_SIZE_ERROR, "RST_STREAM length"));
            }
            Frame::RstStream {
                stream_id: sid,
                code: ErrorCode(be32(payload)),
            }
        }
        kind::SETTINGS => {
            need_conn()?;
            let ack = f & flag::ACK != 0;
            if ack && !payload.is_empty() {
                return Err(conn(
                    ErrorCode::FRAME_SIZE_ERROR,
                    "SETTINGS ACK with payload",
                ));
            }
            if payload.len() % 6 != 0 {
                return Err(conn(ErrorCode::FRAME_SIZE_ERROR, "SETTINGS length"));
            }
            let params = Settings(payload);
            for (id, value) in params.iter() {
                match id {
                    setting::ENABLE_PUSH if value > 1 => {
                        return Err(conn(ErrorCode::PROTOCOL_ERROR, "SETTINGS_ENABLE_PUSH"));
                    }
                    setting::INITIAL_WINDOW_SIZE if value > MAX_WINDOW => {
                        return Err(conn(
                            ErrorCode::FLOW_CONTROL_ERROR,
                            "SETTINGS_INITIAL_WINDOW_SIZE",
                        ));
                    }
                    setting::MAX_FRAME_SIZE
                        if !(DEFAULT_MAX_FRAME_SIZE..=MAX_MAX_FRAME_SIZE).contains(&value) =>
                    {
                        return Err(conn(ErrorCode::PROTOCOL_ERROR, "SETTINGS_MAX_FRAME_SIZE"));
                    }
                    _ => {}
                }
            }
            Frame::Settings { ack, params }
        }
        kind::PUSH_PROMISE => {
            need_stream()?;
            let block = unpad(payload, f & flag::PADDED != 0)?;
            if block.len() < 4 {
                return Err(conn(ErrorCode::FRAME_SIZE_ERROR, "PUSH_PROMISE too short"));
            }
            Frame::PushPromise {
                stream_id: sid,
                promised_id: be32(block) & MAX_WINDOW,
                end_headers: f & flag::END_HEADERS != 0,
                fragment: &block[4..],
            }
        }
        kind::PING => {
            need_conn()?;
            let payload: [u8; 8] = payload
                .try_into()
                .map_err(|_| conn(ErrorCode::FRAME_SIZE_ERROR, "PING length"))?;
            Frame::Ping {
                ack: f & flag::ACK != 0,
                payload,
            }
        }
        kind::GOAWAY => {
            need_conn()?;
            if payload.len() < 8 {
                return Err(conn(ErrorCode::FRAME_SIZE_ERROR, "GOAWAY too short"));
            }
            Frame::GoAway {
                last_stream_id: be32(payload) & MAX_WINDOW,
                code: ErrorCode(be32(&payload[4..])),
                debug: &payload[8..],
            }
        }
        kind::WINDOW_UPDATE => {
            if payload.len() != 4 {
                return Err(conn(ErrorCode::FRAME_SIZE_ERROR, "WINDOW_UPDATE length"));
            }
            let increment = be32(payload) & MAX_WINDOW;
            if increment == 0 {
                return Err(if sid == 0 {
                    conn(ErrorCode::PROTOCOL_ERROR, "WINDOW_UPDATE of 0")
                } else {
                    stream_err(ErrorCode::PROTOCOL_ERROR, "WINDOW_UPDATE of 0")
                });
            }
            Frame::WindowUpdate {
                stream_id: sid,
                increment,
            }
        }
        kind::CONTINUATION => {
            need_stream()?;
            Frame::Continuation {
                stream_id: sid,
                end_headers: f & flag::END_HEADERS != 0,
                fragment: payload,
            }
        }
        other => Frame::Unknown {
            kind: other,
            stream_id: sid,
        },
    };
    Ok(Some((frame, total)))
}

// ---------------------------------------------------------------------------
// Encoding

fn header(out: &mut Vec<u8>, length: usize, kind: u8, flags: u8, stream_id: u32) {
    FrameHeader {
        length: u32::try_from(length).expect("frame length fits in 24 bits"),
        kind,
        flags,
        stream_id,
    }
    .write(out);
}

/// Append a `SETTINGS` frame (or an ACK when `params` is empty and `ack`).
pub fn write_settings(out: &mut Vec<u8>, ack: bool, params: &[(u16, u32)]) {
    header(
        out,
        params.len() * 6,
        kind::SETTINGS,
        if ack { flag::ACK } else { 0 },
        0,
    );
    for (id, v) in params {
        out.extend_from_slice(&id.to_be_bytes());
        out.extend_from_slice(&v.to_be_bytes());
    }
}

/// Append a `HEADERS` frame carrying `block`, followed by `CONTINUATION`
/// frames when it is longer than `max_frame_size`.
pub fn write_headers(
    out: &mut Vec<u8>,
    stream_id: u32,
    block: &[u8],
    end_stream: bool,
    max_frame_size: u32,
) {
    let max = max_frame_size as usize;
    let mut chunks = block.chunks(max.max(1));
    let first = chunks.next().unwrap_or(&[]);
    let more = block.len() > first.len();
    let mut flags = if end_stream { flag::END_STREAM } else { 0 };
    if !more {
        flags |= flag::END_HEADERS;
    }
    header(out, first.len(), kind::HEADERS, flags, stream_id);
    out.extend_from_slice(first);
    let mut rest = chunks.peekable();
    while let Some(chunk) = rest.next() {
        let flags = if rest.peek().is_none() {
            flag::END_HEADERS
        } else {
            0
        };
        header(out, chunk.len(), kind::CONTINUATION, flags, stream_id);
        out.extend_from_slice(chunk);
    }
}

/// Append one `DATA` frame. `data` must fit the peer's maximum frame size.
pub fn write_data(out: &mut Vec<u8>, stream_id: u32, data: &[u8], end_stream: bool) {
    let flags = if end_stream { flag::END_STREAM } else { 0 };
    header(out, data.len(), kind::DATA, flags, stream_id);
    out.extend_from_slice(data);
}

/// Append a `WINDOW_UPDATE` frame.
pub fn write_window_update(out: &mut Vec<u8>, stream_id: u32, increment: u32) {
    debug_assert!(increment > 0 && increment <= MAX_WINDOW);
    header(out, 4, kind::WINDOW_UPDATE, 0, stream_id);
    out.extend_from_slice(&increment.to_be_bytes());
}

/// Append a `RST_STREAM` frame.
pub fn write_rst_stream(out: &mut Vec<u8>, stream_id: u32, code: ErrorCode) {
    header(out, 4, kind::RST_STREAM, 0, stream_id);
    out.extend_from_slice(&code.0.to_be_bytes());
}

/// Append a `PING` frame.
pub fn write_ping(out: &mut Vec<u8>, ack: bool, payload: [u8; 8]) {
    header(out, 8, kind::PING, if ack { flag::ACK } else { 0 }, 0);
    out.extend_from_slice(&payload);
}

/// Append a `GOAWAY` frame.
pub fn write_goaway(out: &mut Vec<u8>, last_stream_id: u32, code: ErrorCode, debug: &[u8]) {
    header(out, 8 + debug.len(), kind::GOAWAY, 0, 0);
    out.extend_from_slice(&(last_stream_id & MAX_WINDOW).to_be_bytes());
    out.extend_from_slice(&code.0.to_be_bytes());
    out.extend_from_slice(debug);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(kind: u8, flags: u8, sid: u32, payload: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        header(&mut v, payload.len(), kind, flags, sid);
        v.extend_from_slice(payload);
        v
    }

    fn one(b: &[u8]) -> Result<Frame<'_>, FrameError> {
        decode(b, DEFAULT_MAX_FRAME_SIZE).map(|f| f.unwrap().0)
    }

    #[test]
    fn incomplete_input_waits() {
        let f = raw(kind::PING, 0, 0, &[0; 8]);
        for n in 0..f.len() {
            assert_eq!(decode(&f[..n], DEFAULT_MAX_FRAME_SIZE), Ok(None), "{n}");
        }
        assert!(decode(&f, DEFAULT_MAX_FRAME_SIZE).unwrap().is_some());
    }

    #[test]
    fn reserved_bit_is_ignored() {
        let mut f = raw(kind::PING, 0, 0, &[0; 8]);
        f[5] |= 0x80;
        assert!(matches!(one(&f), Ok(Frame::Ping { .. })));
    }

    #[test]
    fn padding_is_removed_and_checked() {
        let f = raw(kind::DATA, flag::PADDED, 1, &[2, b'h', b'i', 0, 0]);
        assert_eq!(
            one(&f),
            Ok(Frame::Data {
                stream_id: 1,
                end_stream: false,
                data: b"hi",
                flow_len: 5,
            })
        );
        let bad = raw(kind::DATA, flag::PADDED, 1, &[5, 0, 0]);
        assert!(matches!(
            one(&bad),
            Err(FrameError::Connection(ErrorCode::PROTOCOL_ERROR, _))
        ));
        // Pad length equal to the remaining payload is allowed (empty data).
        let f = raw(kind::DATA, flag::PADDED, 1, &[2, 0, 0]);
        assert!(matches!(one(&f), Ok(Frame::Data { data: [], .. })));
    }

    #[test]
    fn oversized_frame_is_rejected_from_its_header() {
        let mut h = Vec::new();
        header(&mut h, 16_385, kind::DATA, 0, 1);
        assert!(matches!(
            decode(&h, DEFAULT_MAX_FRAME_SIZE),
            Err(FrameError::Connection(ErrorCode::FRAME_SIZE_ERROR, _))
        ));
    }

    #[test]
    fn settings_validation() {
        let s = |id: u16, v: u32| {
            let mut p = id.to_be_bytes().to_vec();
            p.extend_from_slice(&v.to_be_bytes());
            raw(kind::SETTINGS, 0, 0, &p)
        };
        assert!(one(&s(setting::ENABLE_PUSH, 1)).is_ok());
        assert_eq!(
            one(&s(setting::ENABLE_PUSH, 2)),
            Err(conn(ErrorCode::PROTOCOL_ERROR, "SETTINGS_ENABLE_PUSH"))
        );
        assert!(matches!(
            one(&s(setting::INITIAL_WINDOW_SIZE, 1 << 31)),
            Err(FrameError::Connection(ErrorCode::FLOW_CONTROL_ERROR, _))
        ));
        assert!(matches!(
            one(&s(setting::MAX_FRAME_SIZE, 16_383)),
            Err(FrameError::Connection(ErrorCode::PROTOCOL_ERROR, _))
        ));
        assert!(matches!(
            one(&s(setting::MAX_FRAME_SIZE, 1 << 24)),
            Err(FrameError::Connection(ErrorCode::PROTOCOL_ERROR, _))
        ));
        assert!(one(&s(0xff, 7)).is_ok(), "unknown setting ignored");
        assert!(matches!(
            one(&raw(kind::SETTINGS, 0, 0, &[0; 5])),
            Err(FrameError::Connection(ErrorCode::FRAME_SIZE_ERROR, _))
        ));
        assert!(matches!(
            one(&raw(kind::SETTINGS, flag::ACK, 0, &[0; 6])),
            Err(FrameError::Connection(ErrorCode::FRAME_SIZE_ERROR, _))
        ));
        assert!(matches!(
            one(&raw(kind::SETTINGS, 0, 1, &[])),
            Err(FrameError::Connection(ErrorCode::PROTOCOL_ERROR, _))
        ));
    }

    #[test]
    fn stream_zero_rules() {
        for k in [
            kind::DATA,
            kind::HEADERS,
            kind::PRIORITY,
            kind::RST_STREAM,
            kind::CONTINUATION,
        ] {
            assert!(
                matches!(
                    one(&raw(k, 0, 0, &[0; 5])),
                    Err(FrameError::Connection(ErrorCode::PROTOCOL_ERROR, _))
                ),
                "{k}"
            );
        }
        for k in [kind::PING, kind::GOAWAY] {
            assert!(matches!(
                one(&raw(k, 0, 3, &[0; 8])),
                Err(FrameError::Connection(ErrorCode::PROTOCOL_ERROR, _))
            ));
        }
    }

    #[test]
    fn fixed_lengths() {
        assert!(matches!(
            one(&raw(kind::PING, 0, 0, &[0; 7])),
            Err(FrameError::Connection(ErrorCode::FRAME_SIZE_ERROR, _))
        ));
        assert!(matches!(
            one(&raw(kind::RST_STREAM, 0, 1, &[0; 3])),
            Err(FrameError::Connection(ErrorCode::FRAME_SIZE_ERROR, _))
        ));
        assert!(matches!(
            one(&raw(kind::PRIORITY, 0, 1, &[0; 4])),
            Err(FrameError::Stream {
                code: ErrorCode::FRAME_SIZE_ERROR,
                ..
            })
        ));
        assert!(matches!(
            one(&raw(kind::WINDOW_UPDATE, 0, 1, &[0; 3])),
            Err(FrameError::Connection(ErrorCode::FRAME_SIZE_ERROR, _))
        ));
        assert!(matches!(
            one(&raw(kind::GOAWAY, 0, 0, &[0; 7])),
            Err(FrameError::Connection(ErrorCode::FRAME_SIZE_ERROR, _))
        ));
    }

    #[test]
    fn zero_window_increment() {
        assert!(matches!(
            one(&raw(kind::WINDOW_UPDATE, 0, 0, &[0; 4])),
            Err(FrameError::Connection(ErrorCode::PROTOCOL_ERROR, _))
        ));
        assert!(matches!(
            one(&raw(kind::WINDOW_UPDATE, 0, 1, &[0; 4])),
            Err(FrameError::Stream {
                stream_id: 1,
                code: ErrorCode::PROTOCOL_ERROR,
                consumed: 13,
                ..
            })
        ));
    }

    #[test]
    fn self_dependency_is_a_stream_error() {
        assert!(matches!(
            one(&raw(kind::PRIORITY, 0, 3, &[0, 0, 0, 3, 16])),
            Err(FrameError::Stream {
                stream_id: 3,
                code: ErrorCode::PROTOCOL_ERROR,
                ..
            })
        ));
        assert!(matches!(
            one(&raw(
                kind::HEADERS,
                flag::PRIORITY | flag::END_HEADERS,
                5,
                &[0x80, 0, 0, 5, 16, 0x88]
            )),
            Err(FrameError::Stream { stream_id: 5, .. })
        ));
    }

    #[test]
    fn headers_split_into_continuations() {
        let block: Vec<u8> = (0..40u8).collect();
        let mut out = Vec::new();
        write_headers(&mut out, 1, &block, true, 16);
        let mut rest = &out[..];
        let mut got = Vec::new();
        let mut kinds = Vec::new();
        while let Some((f, n)) = decode(rest, 16_384).unwrap() {
            match f {
                Frame::Headers {
                    fragment,
                    end_headers,
                    end_stream,
                    ..
                } => {
                    assert!(end_stream && !end_headers);
                    got.extend_from_slice(fragment);
                    kinds.push('H');
                }
                Frame::Continuation {
                    fragment,
                    end_headers,
                    ..
                } => {
                    got.extend_from_slice(fragment);
                    kinds.push(if end_headers { 'E' } else { 'C' });
                }
                other => panic!("{other:?}"),
            }
            rest = &rest[n..];
        }
        assert_eq!(got, block);
        assert_eq!(kinds, ['H', 'C', 'E']);
    }

    #[test]
    fn round_trips() {
        let mut out = Vec::new();
        write_settings(&mut out, false, &[(setting::ENABLE_PUSH, 0)]);
        write_settings(&mut out, true, &[]);
        write_ping(&mut out, true, *b"12345678");
        write_goaway(&mut out, 7, ErrorCode::ENHANCE_YOUR_CALM, b"bye");
        write_window_update(&mut out, 3, 1000);
        write_rst_stream(&mut out, 3, ErrorCode::CANCEL);
        write_data(&mut out, 3, b"body", true);
        let mut frames = Vec::new();
        let mut rest = &out[..];
        while let Some((f, n)) = decode(rest, 16_384).unwrap() {
            frames.push(format!("{f:?}"));
            rest = &rest[n..];
        }
        assert_eq!(frames.len(), 7);
        assert!(frames[3].contains("ENHANCE_YOUR_CALM"), "{}", frames[3]);
        assert_eq!(format!("{:?}", ErrorCode(0x99)), "ErrorCode(0x99)");
    }

    #[test]
    fn unknown_frames_pass() {
        assert_eq!(
            one(&raw(0xfe, 0xff, 9, b"whatever")),
            Ok(Frame::Unknown {
                kind: 0xfe,
                stream_id: 9
            })
        );
    }
}
