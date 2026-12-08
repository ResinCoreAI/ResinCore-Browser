//! The client side of one HTTP/2 connection as a sans-IO state machine.
//!
//! [`Connection`] knows nothing about sockets: bytes from the peer go in
//! through [`Connection::receive`], bytes for the peer come out of
//! [`Connection::take_output`], and requests are opened with
//! [`Connection::send_request`] and read with [`Connection::poll`]. The
//! blocking driver in `client.rs` (ADR 0030) moves bytes between this and
//! the transport; tests and fuzz targets drive it directly.
//!
//! Hard limits, all checked before anything is buffered: frames longer than
//! 16 KiB (we never raise `SETTINGS_MAX_FRAME_SIZE`), header blocks longer
//! than the header list limit (CONTINUATION floods), header lists past
//! [`Config::max_header_list_size`] and [`Config::max_header_fields`],
//! received data past the windows we granted, empty frames past
//! [`Config::max_empty_frames`], and unsent control replies past
//! [`Config::max_pending_output`]. Server push is disabled.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;

use super::frame::{self, ErrorCode, Frame, FrameError, MAX_WINDOW, setting};
use super::hpack::{Decoder, DecoderLimits, Encoder, Field, HpackError};
use crate::Headers;

/// The client connection preface (RFC 9113 §3.4).
pub const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";

/// Streams we reset recently and whose late frames are therefore ignored.
const RESET_MEMORY: usize = 256;
/// Interim (1xx) responses allowed on one stream.
const MAX_INTERIM: u8 = 8;
/// Bytes a header block may exceed the header list limit by while it is
/// assembled (HPACK framing overhead).
const BLOCK_SLACK: usize = 1024;

/// Connection limits and the settings we announce.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// Most streams we open at once (the peer's
    /// `SETTINGS_MAX_CONCURRENT_STREAMS` may lower it).
    pub max_concurrent_streams: u32,
    /// Receive window of each stream (`SETTINGS_INITIAL_WINDOW_SIZE`).
    pub stream_window: u32,
    /// Receive window of the whole connection.
    pub connection_window: u32,
    /// `SETTINGS_MAX_HEADER_LIST_SIZE`; also caps a header block in transit.
    pub max_header_list_size: u32,
    /// Most fields in one header list.
    pub max_header_fields: usize,
    /// Most frames that carry nothing (empty `DATA` without `END_STREAM`,
    /// empty header fragments) over the connection's life.
    pub max_empty_frames: u32,
    /// Most bytes of unsent output (mostly replies to `PING` and
    /// `SETTINGS`) before the peer is told to calm down.
    pub max_pending_output: usize,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            max_concurrent_streams: 100,
            stream_window: 1 << 20,
            connection_window: 8 << 20,
            max_header_list_size: 64 * 1024,
            max_header_fields: 128,
            max_empty_frames: 1024,
            max_pending_output: 1 << 20,
        }
    }
}

/// Why the connection ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnError {
    /// The `GOAWAY` code (sent or received). `NO_ERROR` for a transport
    /// that closed without one.
    pub code: ErrorCode,
    /// What happened.
    pub reason: &'static str,
    /// Whether the peer ended it (`GOAWAY` received, or the transport
    /// closed), rather than us detecting a protocol error.
    pub by_peer: bool,
}

impl fmt::Display for ConnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let who = if self.by_peer { "peer" } else { "local" };
        write!(f, "{} ({who}: {})", self.code, self.reason)
    }
}

/// Why a stream failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamError {
    /// The server did not process the request (`REFUSED_STREAM`, or the
    /// stream is above the last stream id of a `GOAWAY`): it is safe to
    /// send it again whatever the method.
    Refused,
    /// The peer reset the stream with this code.
    Reset(ErrorCode),
    /// The peer broke a rule on this stream; we reset it with this code.
    Protocol(ErrorCode, &'static str),
    /// The response header list exceeded our limit; we reset the stream.
    HeaderListTooLarge,
    /// The connection ended first.
    Connection(ConnError),
}

impl StreamError {
    /// Whether the server asked for HTTP/1.1 (`HTTP_1_1_REQUIRED`).
    pub fn wants_http1(&self) -> bool {
        match self {
            StreamError::Reset(c) => *c == ErrorCode::HTTP_1_1_REQUIRED,
            StreamError::Connection(e) => e.by_peer && e.code == ErrorCode::HTTP_1_1_REQUIRED,
            _ => false,
        }
    }
}

impl fmt::Display for StreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StreamError::Refused => f.write_str("stream refused"),
            StreamError::Reset(c) => write!(f, "stream reset by peer: {c}"),
            StreamError::Protocol(c, r) => write!(f, "stream protocol error: {c} ({r})"),
            StreamError::HeaderListTooLarge => f.write_str("response header list too large"),
            StreamError::Connection(e) => write!(f, "connection error: {e}"),
        }
    }
}

/// Why a request could not be opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendError {
    /// The connection is closed or going away: use another one.
    Closed,
    /// As many streams are open as the limits allow: wait or use another
    /// connection.
    Busy,
    /// The request header list exceeds the peer's
    /// `SETTINGS_MAX_HEADER_LIST_SIZE`.
    HeadersTooLarge,
}

/// What a request needs to become a header block.
#[derive(Clone, Copy, Debug)]
pub struct RequestHead<'a> {
    /// `:method`
    pub method: &'a str,
    /// `:scheme`
    pub scheme: &'a str,
    /// `:authority`
    pub authority: &'a str,
    /// `:path`
    pub path: &'a str,
    /// Regular fields. Names are lowercased; connection-specific fields
    /// (RFC 9113 §8.2.2) and `Host` are dropped.
    pub headers: &'a Headers,
}

/// A response head.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResponseHead {
    /// `:status`
    pub status: u16,
    /// Regular fields, in order.
    pub headers: Headers,
}

/// What [`Connection::poll`] found on a stream, in this order: one head,
/// any number of data chunks, then the end or a failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Poll {
    /// Nothing new yet.
    Pending,
    /// The final response head (interim `1xx` heads are skipped).
    Head(ResponseHead),
    /// Body bytes. Taking them reopens the flow-control windows.
    Data(Vec<u8>),
    /// The response is complete. The stream is forgotten.
    End,
    /// The stream failed. The stream is forgotten.
    Failed(StreamError),
}

#[derive(Debug)]
struct Stream {
    send_window: i64,
    recv_window: i64,
    recv_unacked: u32,
    /// We sent `END_STREAM`.
    local_closed: bool,
    /// The peer sent `END_STREAM`.
    remote_closed: bool,
    /// Request body not yet sent (flow control).
    pending_body: Vec<u8>,
    pending_off: usize,
    head: Option<ResponseHead>,
    final_head_seen: bool,
    interim: u8,
    data: Vec<u8>,
    received: u64,
    content_length: Option<u64>,
    /// `false` for `HEAD`: `content-length` describes no body here.
    expect_body: bool,
    error: Option<StreamError>,
}

impl Stream {
    /// Counts toward the concurrency limit (RFC 9113 §5.1.2).
    fn is_active(&self) -> bool {
        self.error.is_none() && !(self.local_closed && self.remote_closed)
    }
}

struct PendingBlock {
    stream_id: u32,
    end_stream: bool,
    block: Vec<u8>,
}

/// Client-side HTTP/2 connection state (see the module documentation).
pub struct Connection {
    config: Config,
    out: Vec<u8>,
    inbuf: Vec<u8>,
    closed: Option<ConnError>,
    got_peer_settings: bool,
    /// `GOAWAY` received: (last stream id, code).
    goaway: Option<(u32, ErrorCode)>,
    peer_max_streams: u32,
    peer_initial_window: u32,
    peer_max_frame: u32,
    peer_max_header_list: Option<u32>,
    send_window: i64,
    recv_window: i64,
    recv_unacked: u32,
    next_stream_id: u32,
    streams: BTreeMap<u32, Stream>,
    reset_by_us: VecDeque<u32>,
    decoder: Decoder,
    continuation: Option<PendingBlock>,
    empty_frames: u32,
}

impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connection")
            .field("closed", &self.closed)
            .field("goaway", &self.goaway)
            .field("streams", &self.streams.len())
            .field("next_stream_id", &self.next_stream_id)
            .finish_non_exhaustive()
    }
}

/// Fields that are meaningless in HTTP/2 (RFC 9113 §8.2.2).
fn is_connection_specific(name: &str) -> bool {
    matches!(
        name,
        "connection" | "keep-alive" | "proxy-connection" | "transfer-encoding" | "upgrade"
    )
}

impl Connection {
    /// A new connection. Its output already holds the preface, our
    /// `SETTINGS` and the connection window increase.
    pub fn new(config: Config) -> Connection {
        let mut out = PREFACE.to_vec();
        frame::write_settings(
            &mut out,
            false,
            &[
                (setting::ENABLE_PUSH, 0),
                (setting::INITIAL_WINDOW_SIZE, config.stream_window),
                (setting::MAX_HEADER_LIST_SIZE, config.max_header_list_size),
            ],
        );
        let base = frame::DEFAULT_WINDOW;
        if config.connection_window > base {
            frame::write_window_update(&mut out, 0, config.connection_window - base);
        }
        let limits = DecoderLimits {
            max_table_size: 4096,
            max_list_size: config.max_header_list_size as usize,
            max_fields: config.max_header_fields,
        };
        Connection {
            config,
            out,
            inbuf: Vec::new(),
            closed: None,
            got_peer_settings: false,
            goaway: None,
            peer_max_streams: u32::MAX,
            peer_initial_window: frame::DEFAULT_WINDOW,
            peer_max_frame: frame::DEFAULT_MAX_FRAME_SIZE,
            peer_max_header_list: None,
            send_window: i64::from(frame::DEFAULT_WINDOW),
            recv_window: i64::from(config.connection_window.max(base)),
            recv_unacked: 0,
            next_stream_id: 1,
            streams: BTreeMap::new(),
            reset_by_us: VecDeque::new(),
            decoder: Decoder::new(limits),
            continuation: None,
            empty_frames: 0,
        }
    }

    /// Bytes to send to the peer, taken out of the connection.
    pub fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.out)
    }

    /// Whether there is output to send.
    pub fn has_output(&self) -> bool {
        !self.out.is_empty()
    }

    /// The error that ended the connection, if it has ended.
    pub fn closed(&self) -> Option<ConnError> {
        self.closed
    }

    /// Whether a new stream can be opened now.
    pub fn can_open(&self) -> bool {
        self.closed.is_none()
            && self.goaway.is_none()
            && self.next_stream_id <= MAX_WINDOW
            && self.active_streams() < self.stream_limit()
    }

    /// Whether the connection is usable at all for new streams (now or
    /// once some finish).
    pub fn is_usable(&self) -> bool {
        self.closed.is_none() && self.goaway.is_none() && self.next_stream_id <= MAX_WINDOW
    }

    /// Whether no stream is known (all finished and polled).
    pub fn is_idle(&self) -> bool {
        self.streams.is_empty()
    }

    /// Streams currently counting toward the concurrency limit.
    pub fn active_streams(&self) -> u32 {
        self.streams.values().filter(|s| s.is_active()).count() as u32
    }

    fn stream_limit(&self) -> u32 {
        self.config
            .max_concurrent_streams
            .min(self.peer_max_streams)
    }

    /// Open a stream for a request. `body` is sent as `DATA` as the
    /// windows allow; `head_request` disables `content-length` checks.
    pub fn send_request(
        &mut self,
        req: &RequestHead<'_>,
        body: Option<Vec<u8>>,
        head_request: bool,
    ) -> Result<u32, SendError> {
        if !self.is_usable() {
            return Err(SendError::Closed);
        }
        if !self.can_open() {
            return Err(SendError::Busy);
        }
        let mut fields: Vec<(String, String)> = vec![
            (":method".into(), req.method.into()),
            (":scheme".into(), req.scheme.into()),
            (":authority".into(), req.authority.into()),
            (":path".into(), req.path.into()),
        ];
        for (n, v) in req.headers.iter() {
            let n = n.to_ascii_lowercase();
            if is_connection_specific(&n) || n == "host" || (n == "te" && v != "trailers") {
                continue;
            }
            fields.push((n, v.to_owned()));
        }
        let list_size: usize = fields.iter().map(|(n, v)| n.len() + v.len() + 32).sum();
        if self
            .peer_max_header_list
            .is_some_and(|max| list_size > max as usize)
        {
            return Err(SendError::HeadersTooLarge);
        }
        let block = Encoder.encode(fields.iter().map(|(n, v)| (n.as_str(), v.as_str())));
        let id = self.next_stream_id;
        self.next_stream_id += 2;
        let body = body.filter(|b| !b.is_empty());
        frame::write_headers(
            &mut self.out,
            id,
            &block,
            body.is_none(),
            self.peer_max_frame,
        );
        self.streams.insert(
            id,
            Stream {
                send_window: i64::from(self.peer_initial_window),
                recv_window: i64::from(self.config.stream_window),
                recv_unacked: 0,
                local_closed: body.is_none(),
                remote_closed: false,
                pending_body: body.unwrap_or_default(),
                pending_off: 0,
                head: None,
                final_head_seen: false,
                interim: 0,
                data: Vec::new(),
                received: 0,
                content_length: None,
                expect_body: !head_request,
                error: None,
            },
        );
        self.flush_bodies();
        Ok(id)
    }

    /// What happened on stream `id` (see [`Poll`]).
    pub fn poll(&mut self, id: u32) -> Poll {
        let Some(s) = self.streams.get_mut(&id) else {
            return Poll::Failed(match self.closed {
                Some(e) => StreamError::Connection(e),
                None => StreamError::Protocol(ErrorCode::INTERNAL_ERROR, "unknown stream"),
            });
        };
        if let Some(head) = s.head.take() {
            return Poll::Head(head);
        }
        if !s.data.is_empty() {
            let data = std::mem::take(&mut s.data);
            let n = data.len() as u32;
            self.release(id, n);
            return Poll::Data(data);
        }
        if let Some(e) = s.error {
            self.streams.remove(&id);
            return Poll::Failed(e);
        }
        if s.remote_closed {
            let unfinished = !s.local_closed;
            self.streams.remove(&id);
            if unfinished {
                // The server answered before the whole body was sent
                // (RFC 9113 §8.1): stop sending it.
                self.reset_local(id, ErrorCode::CANCEL);
            }
            return Poll::End;
        }
        Poll::Pending
    }

    /// Give up on stream `id`: reset it if it is still open and forget it.
    pub fn cancel(&mut self, id: u32) {
        if let Some(s) = self.streams.remove(&id) {
            if self.closed.is_none() && s.error.is_none() && !(s.local_closed && s.remote_closed) {
                self.reset_local(id, ErrorCode::CANCEL);
            }
            // Bytes the application will never take still count against the
            // connection window.
            let n = s.data.len() as u32;
            self.release_connection(n);
        }
    }

    /// Start a graceful close: `GOAWAY(NO_ERROR)`, no new streams.
    pub fn close(&mut self) {
        if self.closed.is_none() {
            frame::write_goaway(&mut self.out, 0, ErrorCode::NO_ERROR, b"");
            self.fail_all(ConnError {
                code: ErrorCode::NO_ERROR,
                reason: "closed locally",
                by_peer: false,
            });
        }
    }

    /// The transport reached EOF or failed: every stream fails.
    pub fn transport_closed(&mut self) {
        if self.closed.is_none() {
            self.fail_all(ConnError {
                code: ErrorCode::NO_ERROR,
                reason: "transport closed",
                by_peer: true,
            });
        }
    }

    /// Feed bytes received from the peer. Returns the connection error if
    /// these bytes (or earlier ones) ended the connection; a `GOAWAY` frame
    /// to send is then in the output.
    pub fn receive(&mut self, bytes: &[u8]) -> Result<(), ConnError> {
        if let Some(e) = self.closed {
            return Err(e);
        }
        self.inbuf.extend_from_slice(bytes);
        let buf = std::mem::take(&mut self.inbuf);
        let mut pos = 0;
        let result = loop {
            if self.closed.is_some() {
                break Ok(());
            }
            match frame::decode(&buf[pos..], frame::DEFAULT_MAX_FRAME_SIZE) {
                Ok(None) => break Ok(()),
                Ok(Some((f, n))) => {
                    pos += n;
                    if let Err((code, reason)) = self.handle(f) {
                        break Err((code, reason));
                    }
                }
                Err(FrameError::Connection(code, reason)) => break Err((code, reason)),
                Err(FrameError::Stream {
                    stream_id,
                    code,
                    reason,
                    consumed,
                }) => {
                    pos += consumed;
                    if self.continuation.is_some() {
                        break Err((ErrorCode::PROTOCOL_ERROR, "frame inside a header block"));
                    }
                    if !self.got_peer_settings {
                        break Err((ErrorCode::PROTOCOL_ERROR, "server preface is not SETTINGS"));
                    }
                    if let Err(e) = self.check_known(stream_id) {
                        break Err(e);
                    }
                    self.stream_error(stream_id, code, reason);
                }
            }
        };
        if let Err((code, reason)) = result {
            self.fail_local(code, reason);
        } else if self.out.len() > self.config.max_pending_output {
            self.fail_local(ErrorCode::ENHANCE_YOUR_CALM, "unsent output limit");
        }
        if self.closed.is_none() {
            self.inbuf = buf;
            self.inbuf.drain(..pos);
        }
        match self.closed {
            Some(e) if !e.by_peer => Err(e),
            _ => Ok(()),
        }
    }

    // -----------------------------------------------------------------
    // Frame handling

    /// `Err` = connection error.
    fn handle(&mut self, f: Frame<'_>) -> Result<(), (ErrorCode, &'static str)> {
        if let Some(c) = &self.continuation {
            match f {
                Frame::Continuation { stream_id, .. } if stream_id == c.stream_id => {}
                _ => return Err((ErrorCode::PROTOCOL_ERROR, "frame inside a header block")),
            }
        }
        if !self.got_peer_settings && !matches!(f, Frame::Settings { ack: false, .. }) {
            return Err((ErrorCode::PROTOCOL_ERROR, "server preface is not SETTINGS"));
        }
        match f {
            Frame::Data {
                stream_id,
                end_stream,
                data,
                flow_len,
            } => self.on_data(stream_id, end_stream, data, flow_len),
            Frame::Headers {
                stream_id,
                end_stream,
                end_headers,
                fragment,
                ..
            } => {
                self.check_known(stream_id)?;
                if stream_id % 2 == 0 {
                    return Err((ErrorCode::PROTOCOL_ERROR, "HEADERS on a server stream"));
                }
                self.count_empty(fragment.is_empty() && !end_headers)?;
                self.add_fragment(
                    PendingBlock {
                        stream_id,
                        end_stream,
                        block: Vec::new(),
                    },
                    fragment,
                    end_headers,
                )
            }
            Frame::Continuation {
                end_headers,
                fragment,
                ..
            } => {
                let Some(pending) = self.continuation.take() else {
                    return Err((ErrorCode::PROTOCOL_ERROR, "CONTINUATION without HEADERS"));
                };
                self.count_empty(fragment.is_empty() && !end_headers)?;
                self.add_fragment(pending, fragment, end_headers)
            }
            Frame::Priority { .. } | Frame::Unknown { .. } => Ok(()),
            Frame::RstStream { stream_id, code } => {
                self.check_known(stream_id)?;
                if let Some(s) = self.streams.get_mut(&stream_id) {
                    if s.error.is_none() && !(s.local_closed && s.remote_closed) {
                        s.error = Some(if code == ErrorCode::REFUSED_STREAM {
                            StreamError::Refused
                        } else if code == ErrorCode::NO_ERROR && s.remote_closed {
                            // Response complete; the server just wants no more body.
                            s.local_closed = true;
                            s.pending_body = Vec::new();
                            return Ok(());
                        } else {
                            StreamError::Reset(code)
                        });
                    }
                }
                Ok(())
            }
            Frame::Settings { ack: true, .. } => Ok(()),
            Frame::Settings { ack: false, params } => {
                for (id, value) in params.iter() {
                    match id {
                        setting::ENABLE_PUSH if value != 0 => {
                            return Err((ErrorCode::PROTOCOL_ERROR, "server enabled push"));
                        }
                        setting::MAX_CONCURRENT_STREAMS => self.peer_max_streams = value,
                        setting::INITIAL_WINDOW_SIZE => {
                            let delta = i64::from(value) - i64::from(self.peer_initial_window);
                            for s in self.streams.values_mut() {
                                s.send_window += delta;
                                if s.send_window > i64::from(MAX_WINDOW) {
                                    return Err((
                                        ErrorCode::FLOW_CONTROL_ERROR,
                                        "window overflow from SETTINGS",
                                    ));
                                }
                            }
                            self.peer_initial_window = value;
                        }
                        setting::MAX_FRAME_SIZE => self.peer_max_frame = value,
                        setting::MAX_HEADER_LIST_SIZE => self.peer_max_header_list = Some(value),
                        _ => {}
                    }
                }
                self.got_peer_settings = true;
                frame::write_settings(&mut self.out, true, &[]);
                self.flush_bodies();
                Ok(())
            }
            Frame::PushPromise { .. } => Err((ErrorCode::PROTOCOL_ERROR, "push is disabled")),
            Frame::Ping { ack, payload } => {
                if !ack {
                    frame::write_ping(&mut self.out, true, payload);
                }
                Ok(())
            }
            Frame::GoAway {
                last_stream_id,
                code,
                ..
            } => {
                let last = match self.goaway {
                    Some((prev, _)) => prev.min(last_stream_id),
                    None => last_stream_id,
                };
                self.goaway = Some((last, code));
                for (&id, s) in self.streams.iter_mut() {
                    if id > last && s.error.is_none() {
                        s.error = Some(StreamError::Refused);
                    }
                }
                if code != ErrorCode::NO_ERROR && self.streams.values().all(|s| !s.is_active()) {
                    self.fail_all(ConnError {
                        code,
                        reason: "GOAWAY received",
                        by_peer: true,
                    });
                }
                Ok(())
            }
            Frame::WindowUpdate {
                stream_id,
                increment,
            } => {
                if stream_id == 0 {
                    self.send_window += i64::from(increment);
                    if self.send_window > i64::from(MAX_WINDOW) {
                        return Err((ErrorCode::FLOW_CONTROL_ERROR, "connection window overflow"));
                    }
                } else {
                    self.check_known(stream_id)?;
                    let overflow = match self.streams.get_mut(&stream_id) {
                        Some(s) if s.error.is_none() => {
                            s.send_window += i64::from(increment);
                            s.send_window > i64::from(MAX_WINDOW)
                        }
                        _ => false,
                    };
                    if overflow {
                        self.stream_error(
                            stream_id,
                            ErrorCode::FLOW_CONTROL_ERROR,
                            "stream window overflow",
                        );
                    }
                }
                self.flush_bodies();
                Ok(())
            }
        }
    }

    /// Frames on idle streams are connection errors (RFC 9113 §5.1).
    fn check_known(&self, stream_id: u32) -> Result<(), (ErrorCode, &'static str)> {
        let idle = if stream_id % 2 == 1 {
            stream_id >= self.next_stream_id
        } else {
            // No server stream ever opens: push is disabled.
            true
        };
        if idle {
            Err((ErrorCode::PROTOCOL_ERROR, "frame on an idle stream"))
        } else {
            Ok(())
        }
    }

    fn count_empty(&mut self, empty: bool) -> Result<(), (ErrorCode, &'static str)> {
        if empty {
            self.empty_frames += 1;
            if self.empty_frames > self.config.max_empty_frames {
                return Err((ErrorCode::ENHANCE_YOUR_CALM, "too many empty frames"));
            }
        }
        Ok(())
    }

    fn on_data(
        &mut self,
        id: u32,
        end_stream: bool,
        data: &[u8],
        flow_len: u32,
    ) -> Result<(), (ErrorCode, &'static str)> {
        self.check_known(id)?;
        let reset = self.reset_by_us.contains(&id);
        if i64::from(flow_len) > self.recv_window {
            return Err((ErrorCode::FLOW_CONTROL_ERROR, "connection window exceeded"));
        }
        self.recv_window -= i64::from(flow_len);
        self.count_empty(flow_len == 0 && !end_stream)?;
        let Some(s) = self.streams.get_mut(&id) else {
            // Closed. Ignored after our reset; otherwise a connection error.
            self.release_connection(flow_len);
            return if reset {
                Ok(())
            } else {
                Err((ErrorCode::STREAM_CLOSED, "DATA on a closed stream"))
            };
        };
        let problem = if s.error.is_some() || s.remote_closed {
            Some((ErrorCode::STREAM_CLOSED, "DATA after END_STREAM"))
        } else if !s.final_head_seen {
            Some((ErrorCode::PROTOCOL_ERROR, "DATA before the response head"))
        } else if i64::from(flow_len) > s.recv_window {
            Some((ErrorCode::FLOW_CONTROL_ERROR, "stream window exceeded"))
        } else {
            None
        };
        if let Some((code, reason)) = problem {
            self.release_connection(flow_len);
            if !reset {
                self.stream_error(id, code, reason);
            }
            return Ok(());
        }
        s.recv_window -= i64::from(flow_len);
        s.received += data.len() as u64;
        s.data.extend_from_slice(data);
        let padding = flow_len - data.len() as u32;
        let mut problem = None;
        if s.expect_body {
            if let Some(cl) = s.content_length {
                if s.received > cl || (end_stream && s.received != cl) {
                    problem = Some("content-length mismatch");
                }
            }
        }
        if end_stream {
            s.remote_closed = true;
        }
        if padding > 0 {
            self.release(id, padding);
        }
        if let Some(reason) = problem {
            self.stream_error(id, ErrorCode::PROTOCOL_ERROR, reason);
        }
        Ok(())
    }

    fn add_fragment(
        &mut self,
        mut pending: PendingBlock,
        fragment: &[u8],
        end_headers: bool,
    ) -> Result<(), (ErrorCode, &'static str)> {
        let cap = self.config.max_header_list_size as usize + BLOCK_SLACK;
        if pending.block.len() + fragment.len() > cap {
            return Err((ErrorCode::ENHANCE_YOUR_CALM, "header block too large"));
        }
        pending.block.extend_from_slice(fragment);
        if end_headers {
            self.on_block(pending)
        } else {
            self.continuation = Some(pending);
            Ok(())
        }
    }

    fn on_block(&mut self, p: PendingBlock) -> Result<(), (ErrorCode, &'static str)> {
        let mut fields = Vec::new();
        let decoded = self.decoder.decode(&p.block, &mut fields);
        let too_large = match decoded {
            Ok(()) => false,
            Err(HpackError::ListTooLarge) => true,
            Err(_) => return Err((ErrorCode::COMPRESSION_ERROR, "HPACK decoding failed")),
        };
        let id = p.stream_id;
        let reset = self.reset_by_us.contains(&id);
        let Some(s) = self.streams.get_mut(&id) else {
            return if reset {
                Ok(())
            } else {
                Err((ErrorCode::STREAM_CLOSED, "HEADERS on a closed stream"))
            };
        };
        if reset {
            return Ok(()); // we reset it; the block only kept HPACK in sync
        }
        if s.error.is_some() || s.remote_closed {
            self.stream_error(id, ErrorCode::STREAM_CLOSED, "HEADERS after END_STREAM");
            return Ok(());
        }
        if too_large {
            self.reset_local(id, ErrorCode::PROTOCOL_ERROR);
            if let Some(s) = self.streams.get_mut(&id) {
                s.error = Some(StreamError::HeaderListTooLarge);
            }
            return Ok(());
        }
        match self.apply_block(id, &fields, p.end_stream) {
            Ok(()) => {}
            Err(reason) => self.stream_error(id, ErrorCode::PROTOCOL_ERROR, reason),
        }
        Ok(())
    }

    /// Validate a decoded block as a response head or trailers (RFC 9113
    /// §8.1–8.3). `Err` = malformed: a stream error.
    fn apply_block(
        &mut self,
        id: u32,
        fields: &[Field],
        end_stream: bool,
    ) -> Result<(), &'static str> {
        let s = self.streams.get_mut(&id).expect("caller checked");
        let mut status = None;
        let mut headers = Headers::new();
        let mut regular_seen = false;
        let mut content_length: Option<u64> = None;
        for (name, value) in fields {
            if value.iter().any(|&b| b == 0 || b == b'\r' || b == b'\n') {
                return Err("invalid field value");
            }
            if value.first().is_some_and(|b| *b == b' ' || *b == b'\t')
                || value.last().is_some_and(|b| *b == b' ' || *b == b'\t')
            {
                return Err("field value with surrounding whitespace");
            }
            if name.first() == Some(&b':') {
                if regular_seen {
                    return Err("pseudo-header after a regular field");
                }
                if name.as_slice() != b":status" || status.is_some() || s.final_head_seen {
                    return Err("invalid pseudo-header");
                }
                let text = std::str::from_utf8(value).map_err(|_| "invalid :status")?;
                if text.len() != 3 || !text.bytes().all(|b| b.is_ascii_digit()) {
                    return Err("invalid :status");
                }
                let code: u16 = text.parse().map_err(|_| "invalid :status")?;
                if !(100..=599).contains(&code) {
                    return Err("invalid :status");
                }
                status = Some(code);
                continue;
            }
            regular_seen = true;
            if name.is_empty()
                || !name
                    .iter()
                    .all(|&b| crate::http1::is_tchar(b) && !b.is_ascii_uppercase())
            {
                return Err("invalid field name");
            }
            let name = String::from_utf8_lossy(name).into_owned();
            if is_connection_specific(&name) || name == "te" {
                return Err("connection-specific field");
            }
            let value = String::from_utf8_lossy(value).into_owned();
            if name == "content-length" {
                let n: u64 = (!value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()))
                    .then(|| value.parse().ok())
                    .flatten()
                    .ok_or("invalid content-length")?;
                if content_length.is_some_and(|c| c != n) {
                    return Err("conflicting content-length");
                }
                content_length = Some(n);
            }
            headers.push_unchecked(name, value);
        }
        if !s.final_head_seen {
            let status = status.ok_or("response without :status")?;
            if status == 101 {
                return Err("101 in HTTP/2");
            }
            if status < 200 {
                if end_stream {
                    return Err("END_STREAM on an interim response");
                }
                s.interim += 1;
                if s.interim > MAX_INTERIM {
                    return Err("too many interim responses");
                }
                return Ok(());
            }
            s.final_head_seen = true;
            if matches!(status, 204 | 304) {
                s.expect_body = false;
            }
            s.content_length = content_length;
            s.head = Some(ResponseHead { status, headers });
            if end_stream {
                s.remote_closed = true;
                if s.expect_body && s.content_length.is_some_and(|c| c != 0) {
                    return Err("content-length mismatch");
                }
            }
        } else {
            // Trailers.
            if status.is_some() {
                return Err("pseudo-header in trailers");
            }
            if !end_stream {
                return Err("trailers without END_STREAM");
            }
            s.remote_closed = true;
            if s.expect_body && s.content_length.is_some_and(|c| c != s.received) {
                return Err("content-length mismatch");
            }
        }
        Ok(())
    }

    // -----------------------------------------------------------------
    // Errors

    /// Send `RST_STREAM` and remember to ignore the stream's late frames.
    fn reset_local(&mut self, id: u32, code: ErrorCode) {
        frame::write_rst_stream(&mut self.out, id, code);
        if self.reset_by_us.len() >= RESET_MEMORY {
            self.reset_by_us.pop_front();
        }
        self.reset_by_us.push_back(id);
    }

    fn stream_error(&mut self, id: u32, code: ErrorCode, reason: &'static str) {
        self.reset_local(id, code);
        if let Some(s) = self.streams.get_mut(&id) {
            if s.error.is_none() {
                s.error = Some(StreamError::Protocol(code, reason));
            }
            s.pending_body = Vec::new();
        }
    }

    fn fail_local(&mut self, code: ErrorCode, reason: &'static str) {
        if self.closed.is_some() {
            return;
        }
        // We accept no peer streams, so the last processed one is 0.
        frame::write_goaway(&mut self.out, 0, code, reason.as_bytes());
        self.fail_all(ConnError {
            code,
            reason,
            by_peer: false,
        });
    }

    fn fail_all(&mut self, e: ConnError) {
        self.closed = Some(e);
        self.continuation = None;
        self.inbuf = Vec::new();
        for s in self.streams.values_mut() {
            if s.error.is_none() && !s.remote_closed {
                s.error = Some(StreamError::Connection(e));
            }
            s.pending_body = Vec::new();
        }
    }

    // -----------------------------------------------------------------
    // Flow control

    fn release_connection(&mut self, n: u32) {
        if n == 0 || self.closed.is_some() {
            return;
        }
        self.recv_unacked += n;
        let window = self.config.connection_window.max(frame::DEFAULT_WINDOW);
        if self.recv_unacked >= window / 2 {
            frame::write_window_update(&mut self.out, 0, self.recv_unacked);
            self.recv_window += i64::from(self.recv_unacked);
            self.recv_unacked = 0;
        }
    }

    /// The application consumed `n` bytes of stream `id` (or they were padding).
    fn release(&mut self, id: u32, n: u32) {
        self.release_connection(n);
        let half = self.config.stream_window / 2;
        let closed = self.closed.is_some();
        let mut update = None;
        if let Some(s) = self.streams.get_mut(&id) {
            if !s.remote_closed && s.error.is_none() && !closed {
                s.recv_unacked += n;
                if s.recv_unacked >= half {
                    update = Some(s.recv_unacked);
                    s.recv_window += i64::from(s.recv_unacked);
                    s.recv_unacked = 0;
                }
            }
        }
        if let Some(inc) = update {
            frame::write_window_update(&mut self.out, id, inc);
        }
    }

    /// Send as much pending request body as the windows allow.
    fn flush_bodies(&mut self) {
        if self.closed.is_some() {
            return;
        }
        let max_frame = self.peer_max_frame as usize;
        for (&id, s) in self.streams.iter_mut() {
            if s.local_closed || s.error.is_some() {
                continue;
            }
            loop {
                let left = s.pending_body.len() - s.pending_off;
                let allowed = s.send_window.min(self.send_window).max(0) as usize;
                let n = left.min(allowed).min(max_frame);
                if n == 0 && left > 0 {
                    break;
                }
                let end = n == left;
                let chunk = &s.pending_body[s.pending_off..s.pending_off + n];
                frame::write_data(&mut self.out, id, chunk, end);
                s.pending_off += n;
                s.send_window -= n as i64;
                self.send_window -= n as i64;
                if end {
                    s.local_closed = true;
                    s.pending_body = Vec::new();
                    s.pending_off = 0;
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "conformance.rs"]
mod conformance;
