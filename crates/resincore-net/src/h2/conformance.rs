//! h2spec-style conformance cases for the client [`Connection`].
//!
//! h2spec (<https://github.com/summerwind/h2spec>) tests servers; these are
//! the same RFC 9113 / RFC 7541 sections seen from the client side: a
//! scripted server sends frames, and each case checks the `GOAWAY` or
//! `RST_STREAM` (and code) the client answers with, or that the frame is
//! accepted. Test names carry the h2spec section number. The count of
//! cases is reported in the M5.2 pull request.

use super::*;
use crate::h2::frame::{flag, kind};

/// A raw frame.
fn raw(k: u8, flags: u8, sid: u32, payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::new();
    frame::FrameHeader {
        length: payload.len() as u32,
        kind: k,
        flags,
        stream_id: sid,
    }
    .write(&mut v);
    v.extend_from_slice(payload);
    v
}

fn settings(params: &[(u16, u32)]) -> Vec<u8> {
    let mut v = Vec::new();
    frame::write_settings(&mut v, false, params);
    v
}

/// `:status: 200` (static index 8).
const STATUS_200: &[u8] = &[0x88];

fn block(fields: &[(&str, &str)]) -> Vec<u8> {
    Encoder.encode(fields.iter().copied())
}

fn headers(sid: u32, block: &[u8], end_stream: bool) -> Vec<u8> {
    let f = flag::END_HEADERS | if end_stream { flag::END_STREAM } else { 0 };
    raw(kind::HEADERS, f, sid, block)
}

fn data(sid: u32, payload: &[u8], end_stream: bool) -> Vec<u8> {
    raw(
        kind::DATA,
        if end_stream { flag::END_STREAM } else { 0 },
        sid,
        payload,
    )
}

/// A connection past the preface exchange, with its output drained.
fn ready() -> Connection {
    ready_with(Config::default(), &[])
}

fn ready_with(config: Config, server_settings: &[(u16, u32)]) -> Connection {
    let mut c = Connection::new(config);
    c.take_output();
    c.receive(&settings(server_settings)).unwrap();
    c.take_output();
    c
}

fn get(c: &mut Connection) -> u32 {
    let h = Headers::new();
    let id = c
        .send_request(
            &RequestHead {
                method: "GET",
                scheme: "https",
                authority: "example.com",
                path: "/",
                headers: &h,
            },
            None,
            false,
        )
        .unwrap();
    c.take_output();
    id
}

fn post(c: &mut Connection, body: Vec<u8>) -> u32 {
    let h = Headers::new();
    c.send_request(
        &RequestHead {
            method: "POST",
            scheme: "https",
            authority: "example.com",
            path: "/form",
            headers: &h,
        },
        Some(body),
        false,
    )
    .unwrap()
}

/// All frames in `bytes` as (kind, flags, stream, payload).
fn frames(bytes: &[u8]) -> Vec<(u8, u8, u32, Vec<u8>)> {
    let mut out = Vec::new();
    let mut rest = bytes;
    while let Some(h) = frame::FrameHeader::parse(rest) {
        let end = frame::HEADER_LEN + h.length as usize;
        out.push((
            h.kind,
            h.flags,
            h.stream_id,
            rest[frame::HEADER_LEN..end].to_vec(),
        ));
        rest = &rest[end..];
    }
    assert!(rest.is_empty(), "trailing partial frame");
    out
}

fn code_of(payload: &[u8], at: usize) -> ErrorCode {
    ErrorCode(u32::from_be_bytes(payload[at..at + 4].try_into().unwrap()))
}

/// The client answered with `GOAWAY(code)` and is closed.
#[track_caller]
fn expect_goaway(c: &mut Connection, input: &[u8], code: ErrorCode) {
    let r = c.receive(input);
    let out = frames(&c.take_output());
    let goaway = out
        .iter()
        .find(|f| f.0 == kind::GOAWAY)
        .unwrap_or_else(|| panic!("no GOAWAY, got {out:?} / {r:?}"));
    assert_eq!(code_of(&goaway.3, 4), code, "GOAWAY code");
    assert_eq!(r.unwrap_err().code, code);
    assert!(c.closed().is_some());
    assert!(!c.can_open());
}

/// The client answered with `RST_STREAM(code)` on `sid` and stayed open.
#[track_caller]
fn expect_rst(c: &mut Connection, input: &[u8], sid: u32, code: ErrorCode) {
    c.receive(input).unwrap();
    let out = frames(&c.take_output());
    let rst = out
        .iter()
        .find(|f| f.0 == kind::RST_STREAM)
        .unwrap_or_else(|| panic!("no RST_STREAM, got {out:?}"));
    assert_eq!(rst.2, sid);
    assert_eq!(code_of(&rst.3, 0), code, "RST_STREAM code");
    assert!(c.closed().is_none(), "connection must stay open");
}

/// The input was accepted: no GOAWAY, no RST_STREAM.
#[track_caller]
fn expect_ok(c: &mut Connection, input: &[u8]) -> Vec<(u8, u8, u32, Vec<u8>)> {
    c.receive(input).unwrap();
    let out = frames(&c.take_output());
    assert!(
        !out.iter()
            .any(|f| f.0 == kind::GOAWAY || f.0 == kind::RST_STREAM),
        "{out:?}"
    );
    out
}

fn body_of(c: &mut Connection, id: u32) -> (Option<u16>, Vec<u8>, Option<StreamError>) {
    let mut status = None;
    let mut body = Vec::new();
    loop {
        match c.poll(id) {
            Poll::Pending => return (status, body, None),
            Poll::Head(h) => status = Some(h.status),
            Poll::Data(d) => body.extend_from_slice(&d),
            Poll::End => return (status, body, None),
            Poll::Failed(e) => return (status, body, Some(e)),
        }
    }
}

// --- Client behaviour ------------------------------------------------------

#[test]
fn client_preface_and_settings() {
    let mut c = Connection::new(Config::default());
    let out = c.take_output();
    assert!(out.starts_with(PREFACE));
    let f = frames(&out[PREFACE.len()..]);
    assert_eq!(f[0].0, kind::SETTINGS);
    let params: Vec<(u16, u32)> = f[0]
        .3
        .chunks(6)
        .map(|p| {
            (
                u16::from_be_bytes([p[0], p[1]]),
                u32::from_be_bytes(p[2..6].try_into().unwrap()),
            )
        })
        .collect();
    assert!(params.contains(&(setting::ENABLE_PUSH, 0)));
    assert!(params.contains(&(setting::MAX_HEADER_LIST_SIZE, 64 * 1024)));
    assert_eq!(f[1].0, kind::WINDOW_UPDATE);
    assert_eq!(f[1].2, 0);
}

#[test]
fn request_headers_are_lowercased_and_filtered() {
    let mut c = ready();
    let mut h = Headers::new();
    h.push("Accept", "*/*").unwrap();
    h.push("Connection", "close").unwrap();
    h.push("Host", "x").unwrap();
    h.push("TE", "gzip").unwrap();
    let id = c
        .send_request(
            &RequestHead {
                method: "GET",
                scheme: "https",
                authority: "example.com",
                path: "/p",
                headers: &h,
            },
            None,
            false,
        )
        .unwrap();
    assert_eq!(id, 1);
    let out = frames(&c.take_output());
    assert_eq!(out[0].1, flag::END_HEADERS | flag::END_STREAM);
    let mut d = Decoder::new(DecoderLimits::default());
    let mut fields = Vec::new();
    d.decode(&out[0].3, &mut fields).unwrap();
    let names: Vec<_> = fields
        .iter()
        .map(|(n, _)| String::from_utf8(n.clone()).unwrap())
        .collect();
    assert_eq!(
        names,
        [":method", ":scheme", ":authority", ":path", "accept"]
    );
}

#[test]
fn full_exchange_and_stream_ids() {
    let mut c = ready();
    let a = get(&mut c);
    let b = get(&mut c);
    assert_eq!((a, b), (1, 3));
    expect_ok(&mut c, &headers(3, STATUS_200, false));
    expect_ok(&mut c, &data(3, b"three", true));
    expect_ok(&mut c, &headers(1, STATUS_200, false));
    expect_ok(&mut c, &data(1, b"one", true));
    assert_eq!(body_of(&mut c, 1), (Some(200), b"one".to_vec(), None));
    assert_eq!(body_of(&mut c, 3), (Some(200), b"three".to_vec(), None));
    assert!(c.is_idle());
}

#[test]
fn window_update_after_consumption() {
    let mut c = ready_with(
        Config {
            stream_window: 100,
            ..Config::default()
        },
        &[],
    );
    let id = get(&mut c);
    expect_ok(&mut c, &headers(id, STATUS_200, false));
    expect_ok(&mut c, &data(id, &[7; 60], false));
    assert!(matches!(c.poll(id), Poll::Head(_)));
    assert!(matches!(c.poll(id), Poll::Data(_)));
    let out = frames(&c.take_output());
    assert!(
        out.iter()
            .any(|f| f.0 == kind::WINDOW_UPDATE && f.2 == id && f.3 == 60u32.to_be_bytes()),
        "{out:?}"
    );
}

// --- 3.5 HTTP/2 connection preface -----------------------------------------

#[test]
fn h2spec_3_5_server_preface_must_be_settings() {
    let mut c = Connection::new(Config::default());
    c.take_output();
    let mut ping = Vec::new();
    frame::write_ping(&mut ping, false, [0; 8]);
    expect_goaway(&mut c, &ping, ErrorCode::PROTOCOL_ERROR);
}

#[test]
fn h2spec_3_5_settings_ack_cannot_be_the_preface() {
    let mut c = Connection::new(Config::default());
    c.take_output();
    let mut ack = Vec::new();
    frame::write_settings(&mut ack, true, &[]);
    expect_goaway(&mut c, &ack, ErrorCode::PROTOCOL_ERROR);
}

// --- 4.1 Frame format -------------------------------------------------------

#[test]
fn h2spec_4_1_1_unknown_frame_type_is_ignored() {
    let mut c = ready();
    expect_ok(&mut c, &raw(0x16, 0, 0, b"x"));
}

#[test]
fn h2spec_4_1_2_undefined_flags_are_ignored() {
    let mut c = ready();
    let out = expect_ok(&mut c, &raw(kind::PING, 0x16, 0, &[1; 8]));
    assert_eq!(out[0].0, kind::PING);
}

#[test]
fn h2spec_4_1_3_reserved_bit_is_ignored() {
    let mut c = ready();
    let mut p = raw(kind::PING, 0, 0, &[1; 8]);
    p[5] |= 0x80;
    let out = expect_ok(&mut c, &p);
    assert_eq!(out[0].1, flag::ACK);
}

// --- 4.2 Frame size ---------------------------------------------------------

#[test]
fn h2spec_4_2_1_data_frame_of_max_size_is_accepted() {
    let mut c = ready();
    let id = get(&mut c);
    expect_ok(&mut c, &headers(id, STATUS_200, false));
    expect_ok(&mut c, &data(id, &[0; 16_384], false));
}

#[test]
fn h2spec_4_2_2_data_frame_exceeding_max_size() {
    let mut c = ready();
    let id = get(&mut c);
    expect_ok(&mut c, &headers(id, STATUS_200, false));
    expect_goaway(
        &mut c,
        &data(id, &[0; 16_385], false),
        ErrorCode::FRAME_SIZE_ERROR,
    );
}

#[test]
fn h2spec_4_2_3_headers_frame_exceeding_max_size() {
    let mut c = ready();
    let id = get(&mut c);
    let mut b = STATUS_200.to_vec();
    b.resize(16_385, 0x88);
    expect_goaway(&mut c, &headers(id, &b, false), ErrorCode::FRAME_SIZE_ERROR);
}

// --- 4.3 Header compression and decompression -------------------------------

#[test]
fn h2spec_4_3_1_invalid_header_block_fragment() {
    let mut c = ready();
    let id = get(&mut c);
    // Literal with incremental indexing, new name, truncated.
    expect_goaway(
        &mut c,
        &headers(id, &[0x40, 0x05, b'a'], false),
        ErrorCode::COMPRESSION_ERROR,
    );
}

#[test]
fn h2spec_4_3_2_priority_between_headers_and_continuation() {
    let mut c = ready();
    let id = get(&mut c);
    expect_ok(&mut c, &raw(kind::HEADERS, 0, id, STATUS_200));
    expect_goaway(
        &mut c,
        &raw(kind::PRIORITY, 0, id, &[0, 0, 0, 0, 16]),
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_4_3_3_table_size_update_above_setting() {
    let mut c = ready();
    let id = get(&mut c);
    // Size update to 4097 (> SETTINGS_HEADER_TABLE_SIZE 4096).
    expect_goaway(
        &mut c,
        &headers(id, &[0x3f, 0xe2, 0x1f, 0x88], false),
        ErrorCode::COMPRESSION_ERROR,
    );
}

#[test]
fn h2spec_4_3_dynamic_table_survives_across_blocks() {
    let mut c = ready();
    let a = get(&mut c);
    let b = get(&mut c);
    // Insert "x-k: v" with indexing, then refer to it (index 62) in the next block.
    let mut first = STATUS_200.to_vec();
    first.extend_from_slice(&[0x40, 3, b'x', b'-', b'k', 1, b'v']);
    expect_ok(&mut c, &headers(a, &first, true));
    expect_ok(&mut c, &headers(b, &[0x88, 0xbe], true));
    let Poll::Head(h) = c.poll(b) else { panic!() };
    assert_eq!(h.headers.get("x-k"), Some("v"));
}

// --- 5.1 Stream states ------------------------------------------------------

#[test]
fn h2spec_5_1_1_idle_data() {
    let mut c = ready();
    expect_goaway(&mut c, &data(1, b"x", false), ErrorCode::PROTOCOL_ERROR);
}

#[test]
fn h2spec_5_1_2_idle_rst_stream() {
    let mut c = ready();
    expect_goaway(
        &mut c,
        &raw(kind::RST_STREAM, 0, 1, &[0, 0, 0, 8]),
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_5_1_3_idle_window_update() {
    let mut c = ready();
    expect_goaway(
        &mut c,
        &raw(kind::WINDOW_UPDATE, 0, 1, &[0, 0, 0, 1]),
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_5_1_4_idle_continuation() {
    let mut c = ready();
    expect_goaway(
        &mut c,
        &raw(kind::CONTINUATION, flag::END_HEADERS, 1, STATUS_200),
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_5_1_5_idle_priority_is_allowed() {
    let mut c = ready();
    expect_ok(&mut c, &raw(kind::PRIORITY, 0, 9, &[0, 0, 0, 0, 16]));
}

#[test]
fn h2spec_5_1_6_half_closed_remote_data() {
    let mut c = ready();
    let id = post(&mut c, vec![1; 70_000]); // still sending: half-closed would be remote only
    c.take_output();
    expect_ok(&mut c, &headers(id, STATUS_200, true));
    expect_rst(&mut c, &data(id, b"x", false), id, ErrorCode::STREAM_CLOSED);
}

#[test]
fn h2spec_5_1_7_half_closed_remote_headers() {
    let mut c = ready();
    let id = get(&mut c);
    expect_ok(&mut c, &headers(id, STATUS_200, true));
    expect_rst(
        &mut c,
        &headers(id, STATUS_200, true),
        id,
        ErrorCode::STREAM_CLOSED,
    );
}

#[test]
fn h2spec_5_1_8_closed_stream_data() {
    let mut c = ready();
    let id = get(&mut c);
    expect_ok(&mut c, &headers(id, STATUS_200, true));
    assert_eq!(body_of(&mut c, id).0, Some(200));
    expect_goaway(&mut c, &data(id, b"x", true), ErrorCode::STREAM_CLOSED);
}

#[test]
fn h2spec_5_1_9_closed_stream_headers() {
    let mut c = ready();
    let id = get(&mut c);
    expect_ok(&mut c, &headers(id, STATUS_200, true));
    body_of(&mut c, id);
    expect_goaway(
        &mut c,
        &headers(id, STATUS_200, true),
        ErrorCode::STREAM_CLOSED,
    );
}

#[test]
fn h2spec_5_1_10_frames_after_our_reset_are_ignored() {
    let mut c = ready();
    let id = get(&mut c);
    c.cancel(id);
    let out = frames(&c.take_output());
    assert_eq!(
        (out[0].0, code_of(&out[0].3, 0)),
        (kind::RST_STREAM, ErrorCode::CANCEL)
    );
    expect_ok(&mut c, &headers(id, STATUS_200, false));
    expect_ok(&mut c, &data(id, &[0; 1000], true));
    expect_ok(&mut c, &raw(kind::WINDOW_UPDATE, 0, id, &[0, 0, 0, 1]));
}

#[test]
fn h2spec_5_1_11_closed_stream_window_update_and_rst_are_ignored() {
    let mut c = ready();
    let id = get(&mut c);
    expect_ok(&mut c, &headers(id, STATUS_200, true));
    body_of(&mut c, id);
    expect_ok(&mut c, &raw(kind::WINDOW_UPDATE, 0, id, &[0, 0, 0, 1]));
    expect_ok(&mut c, &raw(kind::RST_STREAM, 0, id, &[0, 0, 0, 8]));
}

#[test]
fn h2spec_5_1_1_server_initiated_stream() {
    let mut c = ready();
    expect_goaway(
        &mut c,
        &headers(2, STATUS_200, false),
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_5_1_2_max_concurrent_streams_is_respected() {
    let mut c = ready_with(Config::default(), &[(setting::MAX_CONCURRENT_STREAMS, 2)]);
    get(&mut c);
    get(&mut c);
    assert!(!c.can_open());
    let h = Headers::new();
    let req = RequestHead {
        method: "GET",
        scheme: "https",
        authority: "a",
        path: "/",
        headers: &h,
    };
    assert_eq!(c.send_request(&req, None, false), Err(SendError::Busy));
    expect_ok(&mut c, &headers(1, STATUS_200, true));
    assert!(c.can_open(), "a closed stream frees a slot");
}

// --- 5.3 Stream priority ----------------------------------------------------

#[test]
fn h2spec_5_3_1_self_dependency_headers() {
    let mut c = ready();
    let id = get(&mut c);
    let mut p = vec![0, 0, 0, id as u8, 16];
    p.extend_from_slice(STATUS_200);
    expect_rst(
        &mut c,
        &raw(kind::HEADERS, flag::END_HEADERS | flag::PRIORITY, id, &p),
        id,
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_5_3_1_self_dependency_priority() {
    let mut c = ready();
    let id = get(&mut c);
    expect_rst(
        &mut c,
        &raw(kind::PRIORITY, 0, id, &[0, 0, 0, id as u8, 16]),
        id,
        ErrorCode::PROTOCOL_ERROR,
    );
}

// --- 5.4 Error handling -----------------------------------------------------

#[test]
fn h2spec_5_4_1_connection_error_fails_every_stream() {
    let mut c = ready();
    let a = get(&mut c);
    let b = get(&mut c);
    expect_goaway(
        &mut c,
        &raw(kind::PING, 0, 0, &[0; 3]),
        ErrorCode::FRAME_SIZE_ERROR,
    );
    for id in [a, b] {
        assert!(matches!(
            c.poll(id),
            Poll::Failed(StreamError::Connection(ConnError {
                code: ErrorCode::FRAME_SIZE_ERROR,
                by_peer: false,
                ..
            }))
        ));
    }
    assert!(
        c.receive(&settings(&[])).is_err(),
        "nothing processed after"
    );
    assert!(c.take_output().is_empty());
}

#[test]
fn h2spec_5_4_2_stream_error_keeps_the_connection() {
    let mut c = ready();
    let a = get(&mut c);
    let b = get(&mut c);
    expect_rst(
        &mut c,
        &raw(kind::WINDOW_UPDATE, 0, a, &[0, 0, 0, 0]),
        a,
        ErrorCode::PROTOCOL_ERROR,
    );
    expect_ok(&mut c, &headers(b, STATUS_200, true));
    assert_eq!(body_of(&mut c, b).0, Some(200));
    assert!(matches!(
        body_of(&mut c, a).2,
        Some(StreamError::Protocol(ErrorCode::PROTOCOL_ERROR, _))
    ));
}

// --- 5.5 Extending HTTP/2 ---------------------------------------------------

#[test]
fn h2spec_5_5_1_unknown_frame_inside_header_block() {
    let mut c = ready();
    let id = get(&mut c);
    expect_ok(&mut c, &raw(kind::HEADERS, 0, id, STATUS_200));
    expect_goaway(&mut c, &raw(0x16, 0, id, b""), ErrorCode::PROTOCOL_ERROR);
}

#[test]
fn h2spec_5_5_2_unknown_frame_on_a_stream_is_ignored() {
    let mut c = ready();
    let id = get(&mut c);
    expect_ok(&mut c, &raw(0x20, 0xff, id, b"ext"));
}

// --- 6.1 DATA ---------------------------------------------------------------

#[test]
fn h2spec_6_1_1_data_on_stream_zero() {
    let mut c = ready();
    expect_goaway(&mut c, &data(0, b"x", false), ErrorCode::PROTOCOL_ERROR);
}

#[test]
fn h2spec_6_1_2_data_with_invalid_padding() {
    let mut c = ready();
    let id = get(&mut c);
    expect_ok(&mut c, &headers(id, STATUS_200, false));
    expect_goaway(
        &mut c,
        &raw(kind::DATA, flag::PADDED, id, &[6, 1, 2, 3, 4, 5]),
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_6_1_3_padding_counts_toward_flow_control() {
    let mut c = ready_with(
        Config {
            stream_window: 20,
            ..Config::default()
        },
        &[],
    );
    let id = get(&mut c);
    expect_ok(&mut c, &headers(id, STATUS_200, false));
    // 1 pad-length byte + 5 data + 14 padding = 20: exactly the window.
    let mut p = vec![14];
    p.extend_from_slice(b"hello");
    p.extend_from_slice(&[0; 14]);
    let out = expect_ok(&mut c, &raw(kind::DATA, flag::PADDED, id, &p));
    // The 15 bytes of padding are given back at once; the 5 data bytes
    // only when the application reads them.
    assert_eq!(
        out,
        [(kind::WINDOW_UPDATE, 0, id, 15u32.to_be_bytes().to_vec())]
    );
    expect_rst(
        &mut c,
        &data(id, &[0; 16], false),
        id,
        ErrorCode::FLOW_CONTROL_ERROR,
    );
}

#[test]
fn h2spec_6_1_4_data_before_headers() {
    let mut c = ready();
    let id = get(&mut c);
    expect_rst(&mut c, &data(id, b"x", true), id, ErrorCode::PROTOCOL_ERROR);
}

// --- 6.2 HEADERS ------------------------------------------------------------

#[test]
fn h2spec_6_2_1_headers_on_stream_zero() {
    let mut c = ready();
    expect_goaway(
        &mut c,
        &headers(0, STATUS_200, true),
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_6_2_2_headers_with_invalid_padding() {
    let mut c = ready();
    let id = get(&mut c);
    expect_goaway(
        &mut c,
        &raw(
            kind::HEADERS,
            flag::PADDED | flag::END_HEADERS,
            id,
            &[3, 0x88],
        ),
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_6_2_3_headers_then_other_stream_continuation() {
    let mut c = ready();
    let a = get(&mut c);
    let b = get(&mut c);
    expect_ok(&mut c, &raw(kind::HEADERS, 0, a, STATUS_200));
    expect_goaway(
        &mut c,
        &raw(kind::CONTINUATION, flag::END_HEADERS, b, b""),
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_6_2_4_headers_then_data() {
    let mut c = ready();
    let id = get(&mut c);
    expect_ok(&mut c, &raw(kind::HEADERS, 0, id, STATUS_200));
    expect_goaway(&mut c, &data(id, b"x", true), ErrorCode::PROTOCOL_ERROR);
}

#[test]
fn h2spec_6_2_5_padded_headers_with_priority() {
    let mut c = ready();
    let id = get(&mut c);
    let mut p = vec![2, 0, 0, 0, 0, 16];
    p.extend_from_slice(STATUS_200);
    p.extend_from_slice(&[0, 0]);
    expect_ok(
        &mut c,
        &raw(
            kind::HEADERS,
            flag::PADDED | flag::PRIORITY | flag::END_HEADERS | flag::END_STREAM,
            id,
            &p,
        ),
    );
    assert_eq!(body_of(&mut c, id).0, Some(200));
}

// --- 6.3 PRIORITY -----------------------------------------------------------

#[test]
fn h2spec_6_3_1_priority_on_stream_zero() {
    let mut c = ready();
    expect_goaway(
        &mut c,
        &raw(kind::PRIORITY, 0, 0, &[0, 0, 0, 1, 16]),
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_6_3_2_priority_with_bad_length() {
    let mut c = ready();
    let id = get(&mut c);
    expect_rst(
        &mut c,
        &raw(kind::PRIORITY, 0, id, &[0, 0, 0, 0, 16, 0]),
        id,
        ErrorCode::FRAME_SIZE_ERROR,
    );
}

// --- 6.4 RST_STREAM ---------------------------------------------------------

#[test]
fn h2spec_6_4_1_rst_stream_on_stream_zero() {
    let mut c = ready();
    expect_goaway(
        &mut c,
        &raw(kind::RST_STREAM, 0, 0, &[0, 0, 0, 8]),
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_6_4_2_rst_stream_with_bad_length() {
    let mut c = ready();
    let id = get(&mut c);
    expect_goaway(
        &mut c,
        &raw(kind::RST_STREAM, 0, id, &[0, 0, 0, 8, 0]),
        ErrorCode::FRAME_SIZE_ERROR,
    );
}

#[test]
fn h2spec_6_4_3_rst_stream_fails_the_stream() {
    let mut c = ready();
    let a = get(&mut c);
    let b = get(&mut c);
    expect_ok(&mut c, &raw(kind::RST_STREAM, 0, a, &[0, 0, 0, 2]));
    expect_ok(&mut c, &raw(kind::RST_STREAM, 0, b, &[0, 0, 0, 7]));
    assert_eq!(
        body_of(&mut c, a).2,
        Some(StreamError::Reset(ErrorCode::INTERNAL_ERROR))
    );
    assert_eq!(body_of(&mut c, b).2, Some(StreamError::Refused));
}

#[test]
fn rst_stream_http_1_1_required() {
    let mut c = ready();
    let id = get(&mut c);
    expect_ok(&mut c, &raw(kind::RST_STREAM, 0, id, &[0, 0, 0, 0xd]));
    assert!(body_of(&mut c, id).2.unwrap().wants_http1());
}

// --- 6.5 SETTINGS -----------------------------------------------------------

#[test]
fn h2spec_6_5_1_settings_ack_with_payload() {
    let mut c = ready();
    expect_goaway(
        &mut c,
        &raw(kind::SETTINGS, flag::ACK, 0, &[0, 3, 0, 0, 0, 1]),
        ErrorCode::FRAME_SIZE_ERROR,
    );
}

#[test]
fn h2spec_6_5_2_settings_on_a_stream() {
    let mut c = ready();
    expect_goaway(
        &mut c,
        &raw(kind::SETTINGS, 0, 1, &[0, 3, 0, 0, 0, 1]),
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_6_5_3_settings_with_bad_length() {
    let mut c = ready();
    expect_goaway(
        &mut c,
        &raw(kind::SETTINGS, 0, 0, &[0, 3, 0, 0, 0]),
        ErrorCode::FRAME_SIZE_ERROR,
    );
}

#[test]
fn h2spec_6_5_3_settings_are_acknowledged() {
    let mut c = ready();
    let out = expect_ok(&mut c, &settings(&[(setting::MAX_CONCURRENT_STREAMS, 5)]));
    assert_eq!(out, [(kind::SETTINGS, flag::ACK, 0, Vec::new())]);
}

#[test]
fn h2spec_6_5_2_1_enable_push_invalid_value() {
    let mut c = ready();
    expect_goaway(
        &mut c,
        &settings(&[(setting::ENABLE_PUSH, 2)]),
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_6_5_2_2_server_enabling_push() {
    let mut c = ready();
    expect_goaway(
        &mut c,
        &settings(&[(setting::ENABLE_PUSH, 1)]),
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_6_5_2_3_initial_window_size_too_large() {
    let mut c = ready();
    expect_goaway(
        &mut c,
        &settings(&[(setting::INITIAL_WINDOW_SIZE, 1 << 31)]),
        ErrorCode::FLOW_CONTROL_ERROR,
    );
}

#[test]
fn h2spec_6_5_2_4_max_frame_size_too_small() {
    let mut c = ready();
    expect_goaway(
        &mut c,
        &settings(&[(setting::MAX_FRAME_SIZE, 16_383)]),
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_6_5_2_5_max_frame_size_too_large() {
    let mut c = ready();
    expect_goaway(
        &mut c,
        &settings(&[(setting::MAX_FRAME_SIZE, 1 << 24)]),
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_6_5_2_6_unknown_setting_is_ignored() {
    let mut c = ready();
    expect_ok(&mut c, &settings(&[(0xff, 1)]));
}

#[test]
fn h2spec_6_5_3_values_apply_in_order() {
    let mut c = ready_with(
        Config::default(),
        &[
            (setting::MAX_CONCURRENT_STREAMS, 0),
            (setting::MAX_CONCURRENT_STREAMS, 1),
        ],
    );
    assert!(c.can_open());
    get(&mut c);
    assert!(!c.can_open());
}

#[test]
fn peer_max_frame_size_splits_request_data() {
    let mut c = ready_with(Config::default(), &[(setting::MAX_FRAME_SIZE, 20_000)]);
    post(&mut c, vec![9; 50_000]);
    let out = frames(&c.take_output());
    let sizes: Vec<_> = out
        .iter()
        .filter(|f| f.0 == kind::DATA)
        .map(|f| f.3.len())
        .collect();
    // Limited first by the 65 535-byte default windows.
    assert_eq!(sizes, [20_000, 20_000, 10_000]);
}

#[test]
fn peer_max_header_list_size_is_respected() {
    let mut c = ready_with(Config::default(), &[(setting::MAX_HEADER_LIST_SIZE, 100)]);
    let mut h = Headers::new();
    h.push("x-long", &"v".repeat(200)).unwrap();
    let req = RequestHead {
        method: "GET",
        scheme: "https",
        authority: "a",
        path: "/",
        headers: &h,
    };
    assert_eq!(
        c.send_request(&req, None, false),
        Err(SendError::HeadersTooLarge)
    );
}

// --- 6.7 PING ---------------------------------------------------------------

#[test]
fn h2spec_6_7_1_ping_is_answered() {
    let mut c = ready();
    let out = expect_ok(&mut c, &raw(kind::PING, 0, 0, b"h2spec!!"));
    assert_eq!(out, [(kind::PING, flag::ACK, 0, b"h2spec!!".to_vec())]);
}

#[test]
fn h2spec_6_7_2_ping_ack_is_not_answered() {
    let mut c = ready();
    let out = expect_ok(&mut c, &raw(kind::PING, flag::ACK, 0, &[0; 8]));
    assert!(out.is_empty());
}

#[test]
fn h2spec_6_7_3_ping_on_a_stream() {
    let mut c = ready();
    expect_goaway(
        &mut c,
        &raw(kind::PING, 0, 1, &[0; 8]),
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_6_7_4_ping_with_bad_length() {
    let mut c = ready();
    expect_goaway(
        &mut c,
        &raw(kind::PING, 0, 0, &[0; 6]),
        ErrorCode::FRAME_SIZE_ERROR,
    );
}

// --- 6.8 GOAWAY -------------------------------------------------------------

#[test]
fn h2spec_6_8_1_goaway_on_a_stream() {
    let mut c = ready();
    expect_goaway(
        &mut c,
        &raw(kind::GOAWAY, 0, 1, &[0; 8]),
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_6_8_2_goaway_refuses_later_streams() {
    let mut c = ready();
    let a = get(&mut c);
    let b = get(&mut c);
    let mut g = Vec::new();
    frame::write_goaway(&mut g, a, ErrorCode::NO_ERROR, b"");
    expect_ok(&mut c, &g);
    assert!(!c.can_open() && !c.is_usable());
    assert_eq!(body_of(&mut c, b).2, Some(StreamError::Refused));
    expect_ok(&mut c, &headers(a, STATUS_200, true));
    assert_eq!(body_of(&mut c, a).0, Some(200), "streams below last finish");
}

#[test]
fn goaway_with_error_and_no_streams_closes() {
    let mut c = ready();
    let mut g = Vec::new();
    frame::write_goaway(&mut g, 0, ErrorCode::HTTP_1_1_REQUIRED, b"");
    c.receive(&g).unwrap();
    let e = c.closed().unwrap();
    assert!(e.by_peer && e.code == ErrorCode::HTTP_1_1_REQUIRED);
}

// --- 6.9 WINDOW_UPDATE ------------------------------------------------------

#[test]
fn h2spec_6_9_1_zero_increment_on_connection() {
    let mut c = ready();
    expect_goaway(
        &mut c,
        &raw(kind::WINDOW_UPDATE, 0, 0, &[0; 4]),
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_6_9_2_zero_increment_on_stream() {
    let mut c = ready();
    let id = get(&mut c);
    expect_rst(
        &mut c,
        &raw(kind::WINDOW_UPDATE, 0, id, &[0; 4]),
        id,
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_6_9_3_window_update_with_bad_length() {
    let mut c = ready();
    expect_goaway(
        &mut c,
        &raw(kind::WINDOW_UPDATE, 0, 0, &[0, 0, 0, 1, 0]),
        ErrorCode::FRAME_SIZE_ERROR,
    );
}

#[test]
fn h2spec_6_9_1_1_connection_window_overflow() {
    let mut c = ready();
    expect_goaway(
        &mut c,
        &raw(kind::WINDOW_UPDATE, 0, 0, &MAX_WINDOW.to_be_bytes()),
        ErrorCode::FLOW_CONTROL_ERROR,
    );
}

#[test]
fn h2spec_6_9_1_2_stream_window_overflow() {
    let mut c = ready();
    let id = get(&mut c);
    expect_rst(
        &mut c,
        &raw(kind::WINDOW_UPDATE, 0, id, &MAX_WINDOW.to_be_bytes()),
        id,
        ErrorCode::FLOW_CONTROL_ERROR,
    );
}

#[test]
fn h2spec_6_9_1_3_sending_waits_for_window() {
    let mut c = ready_with(Config::default(), &[(setting::INITIAL_WINDOW_SIZE, 10)]);
    let id = post(&mut c, b"0123456789abcdef".to_vec());
    let sent: Vec<_> = frames(&c.take_output())
        .into_iter()
        .filter(|f| f.0 == kind::DATA)
        .collect();
    assert_eq!(sent.len(), 1);
    assert_eq!((sent[0].1, sent[0].3.as_slice()), (0, &b"0123456789"[..]));
    let out = expect_ok(&mut c, &raw(kind::WINDOW_UPDATE, 0, id, &[0, 0, 0, 6]));
    assert_eq!(out[0].1, flag::END_STREAM);
    assert_eq!(out[0].3, b"abcdef");
}

#[test]
fn h2spec_6_9_1_4_data_beyond_connection_window() {
    let mut c = ready_with(
        Config {
            connection_window: frame::DEFAULT_WINDOW,
            ..Config::default()
        },
        &[],
    );
    let ids = [
        get(&mut c),
        get(&mut c),
        get(&mut c),
        get(&mut c),
        get(&mut c),
    ];
    for &id in &ids {
        expect_ok(&mut c, &headers(id, STATUS_200, false));
    }
    for &id in &ids[..4] {
        expect_ok(&mut c, &data(id, &[0; 16_000], false));
    }
    expect_goaway(
        &mut c,
        &data(ids[4], &[0; 2_000], false),
        ErrorCode::FLOW_CONTROL_ERROR,
    );
}

#[test]
fn h2spec_6_9_2_1_initial_window_change_adjusts_streams() {
    let mut c = ready_with(Config::default(), &[(setting::INITIAL_WINDOW_SIZE, 0)]);
    post(&mut c, b"hello".to_vec());
    assert!(
        !frames(&c.take_output()).iter().any(|f| f.0 == kind::DATA),
        "zero window"
    );
    let out = expect_ok(&mut c, &settings(&[(setting::INITIAL_WINDOW_SIZE, 5)]));
    assert!(out.iter().any(|f| f.0 == kind::DATA && f.3 == b"hello"));
}

#[test]
fn h2spec_6_9_2_2_negative_window() {
    let mut c = ready_with(Config::default(), &[(setting::INITIAL_WINDOW_SIZE, 10)]);
    let id = post(&mut c, vec![1; 30]);
    c.take_output();
    // Window 10, all used; shrinking to 0 makes it -10; +15 leaves 5.
    expect_ok(&mut c, &settings(&[(setting::INITIAL_WINDOW_SIZE, 0)]));
    let out = expect_ok(&mut c, &raw(kind::WINDOW_UPDATE, 0, id, &[0, 0, 0, 15]));
    let sent: usize = out
        .iter()
        .filter(|f| f.0 == kind::DATA)
        .map(|f| f.3.len())
        .sum();
    assert_eq!(sent, 5);
}

#[test]
fn h2spec_6_9_2_3_settings_window_overflow() {
    let mut c = ready();
    let id = get(&mut c);
    expect_ok(
        &mut c,
        &raw(
            kind::WINDOW_UPDATE,
            0,
            id,
            &(MAX_WINDOW - 65_535).to_be_bytes(),
        ),
    );
    expect_goaway(
        &mut c,
        &settings(&[(setting::INITIAL_WINDOW_SIZE, 65_536)]),
        ErrorCode::FLOW_CONTROL_ERROR,
    );
}

// --- 6.10 CONTINUATION ------------------------------------------------------

#[test]
fn h2spec_6_10_1_multiple_continuations() {
    let mut c = ready();
    let id = get(&mut c);
    let b = block(&[(":status", "200"), ("x-a", "1"), ("x-b", "2")]);
    let (h, rest) = b.split_at(1);
    let (c1, c2) = rest.split_at(rest.len() / 2);
    expect_ok(&mut c, &raw(kind::HEADERS, flag::END_STREAM, id, h));
    expect_ok(&mut c, &raw(kind::CONTINUATION, 0, id, c1));
    expect_ok(&mut c, &raw(kind::CONTINUATION, flag::END_HEADERS, id, c2));
    let Poll::Head(head) = c.poll(id) else {
        panic!()
    };
    assert_eq!(head.headers.get("x-b"), Some("2"));
}

#[test]
fn h2spec_6_10_2_continuation_after_end_headers() {
    let mut c = ready();
    let id = get(&mut c);
    expect_ok(&mut c, &headers(id, STATUS_200, false));
    expect_goaway(
        &mut c,
        &raw(kind::CONTINUATION, flag::END_HEADERS, id, &[0x5f, 0]),
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_6_10_3_continuation_on_stream_zero() {
    let mut c = ready();
    let id = get(&mut c);
    expect_ok(&mut c, &raw(kind::HEADERS, 0, id, STATUS_200));
    expect_goaway(
        &mut c,
        &raw(kind::CONTINUATION, flag::END_HEADERS, 0, b""),
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_6_10_4_continuation_after_data() {
    let mut c = ready();
    let id = get(&mut c);
    expect_ok(&mut c, &headers(id, STATUS_200, false));
    expect_ok(&mut c, &data(id, b"x", false));
    expect_goaway(
        &mut c,
        &raw(kind::CONTINUATION, flag::END_HEADERS, id, b""),
        ErrorCode::PROTOCOL_ERROR,
    );
}

// --- 8.1 HTTP message exchanges ---------------------------------------------

#[test]
fn h2spec_8_1_trailers() {
    let mut c = ready();
    let id = get(&mut c);
    expect_ok(&mut c, &headers(id, STATUS_200, false));
    expect_ok(&mut c, &data(id, b"body", false));
    expect_ok(&mut c, &headers(id, &block(&[("x-checksum", "1")]), true));
    assert_eq!(body_of(&mut c, id), (Some(200), b"body".to_vec(), None));
}

#[test]
fn h2spec_8_1_trailers_without_end_stream() {
    let mut c = ready();
    let id = get(&mut c);
    expect_ok(&mut c, &headers(id, STATUS_200, false));
    expect_rst(
        &mut c,
        &headers(id, &block(&[("x-checksum", "1")]), false),
        id,
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_8_1_trailers_with_pseudo_header() {
    let mut c = ready();
    let id = get(&mut c);
    expect_ok(&mut c, &headers(id, STATUS_200, false));
    expect_rst(
        &mut c,
        &headers(id, STATUS_200, true),
        id,
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_8_1_interim_responses_are_skipped() {
    let mut c = ready();
    let id = get(&mut c);
    expect_ok(&mut c, &headers(id, &block(&[(":status", "103")]), false));
    expect_ok(&mut c, &headers(id, &block(&[(":status", "100")]), false));
    expect_ok(&mut c, &headers(id, STATUS_200, true));
    assert_eq!(body_of(&mut c, id).0, Some(200));
}

#[test]
fn h2spec_8_1_interim_with_end_stream() {
    let mut c = ready();
    let id = get(&mut c);
    expect_rst(
        &mut c,
        &headers(id, &block(&[(":status", "100")]), true),
        id,
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_8_1_switching_protocols_is_malformed() {
    let mut c = ready();
    let id = get(&mut c);
    expect_rst(
        &mut c,
        &headers(id, &block(&[(":status", "101")]), false),
        id,
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn server_answering_before_the_body_is_sent() {
    let mut c = ready_with(Config::default(), &[(setting::INITIAL_WINDOW_SIZE, 1)]);
    let id = post(&mut c, vec![0; 100]);
    c.take_output();
    expect_ok(&mut c, &headers(id, &block(&[(":status", "413")]), true));
    expect_ok(&mut c, &raw(kind::RST_STREAM, 0, id, &[0; 4]));
    assert_eq!(body_of(&mut c, id), (Some(413), Vec::new(), None));
}

// --- 8.2 HTTP fields --------------------------------------------------------

fn malformed(fields: &[(&str, &str)]) {
    let mut c = ready();
    let id = get(&mut c);
    expect_rst(
        &mut c,
        &headers(id, &block(fields), true),
        id,
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn h2spec_8_1_2_1_uppercase_field_name() {
    malformed(&[(":status", "200"), ("X-Upper", "1")]);
}

#[test]
fn h2spec_8_1_2_1_unknown_pseudo_header() {
    malformed(&[(":status", "200"), (":foo", "1")]);
}

#[test]
fn h2spec_8_1_2_1_request_pseudo_header_in_response() {
    malformed(&[(":status", "200"), (":path", "/")]);
}

#[test]
fn h2spec_8_1_2_1_pseudo_header_after_regular() {
    malformed(&[("x-a", "1"), (":status", "200")]);
}

#[test]
fn h2spec_8_1_2_1_duplicate_status() {
    malformed(&[(":status", "200"), (":status", "204")]);
}

#[test]
fn h2spec_8_1_2_2_connection_specific_field() {
    malformed(&[(":status", "200"), ("connection", "keep-alive")]);
    malformed(&[(":status", "200"), ("transfer-encoding", "chunked")]);
    malformed(&[(":status", "200"), ("te", "trailers")]);
}

#[test]
fn h2spec_8_1_2_4_missing_status() {
    malformed(&[("x-a", "1")]);
}

#[test]
fn h2spec_8_1_2_4_invalid_status() {
    malformed(&[(":status", "20")]);
    malformed(&[(":status", "abc")]);
    malformed(&[(":status", "999")]);
}

#[test]
fn h2spec_8_1_2_6_content_length_mismatch() {
    let mut c = ready();
    let id = get(&mut c);
    expect_ok(
        &mut c,
        &headers(
            id,
            &block(&[(":status", "200"), ("content-length", "3")]),
            false,
        ),
    );
    expect_rst(
        &mut c,
        &data(id, b"four", true),
        id,
        ErrorCode::PROTOCOL_ERROR,
    );
    malformed(&[(":status", "200"), ("content-length", "5")]);
    malformed(&[
        (":status", "200"),
        ("content-length", "1"),
        ("content-length", "2"),
    ]);
}

#[test]
fn content_length_on_head_and_304_describes_no_body() {
    let mut c = ready();
    let h = Headers::new();
    let id = c
        .send_request(
            &RequestHead {
                method: "HEAD",
                scheme: "https",
                authority: "a",
                path: "/",
                headers: &h,
            },
            None,
            true,
        )
        .unwrap();
    expect_ok(
        &mut c,
        &headers(
            id,
            &block(&[(":status", "200"), ("content-length", "99")]),
            true,
        ),
    );
    let id = get(&mut c);
    expect_ok(
        &mut c,
        &headers(
            id,
            &block(&[(":status", "304"), ("content-length", "99")]),
            true,
        ),
    );
}

#[test]
fn invalid_field_values() {
    malformed(&[(":status", "200"), ("x-a", "a\r\nb")]);
    malformed(&[(":status", "200"), ("x-a", " padded")]);
}

#[test]
fn h2spec_8_2_push_promise_is_refused() {
    let mut c = ready();
    let id = get(&mut c);
    let mut p = vec![0, 0, 0, 2];
    p.extend_from_slice(&block(&[(":method", "GET"), (":path", "/x")]));
    expect_goaway(
        &mut c,
        &raw(kind::PUSH_PROMISE, flag::END_HEADERS, id, &p),
        ErrorCode::PROTOCOL_ERROR,
    );
}

// --- HPACK (h2spec "hpack" group) -------------------------------------------

#[test]
fn hpack_2_3_3_index_zero() {
    let mut c = ready();
    let id = get(&mut c);
    expect_goaway(
        &mut c,
        &headers(id, &[0x80], true),
        ErrorCode::COMPRESSION_ERROR,
    );
}

#[test]
fn hpack_2_3_3_index_past_the_tables() {
    let mut c = ready();
    let id = get(&mut c);
    expect_goaway(
        &mut c,
        &headers(id, &[0xbe], true),
        ErrorCode::COMPRESSION_ERROR,
    );
}

#[test]
fn hpack_4_2_size_update_after_a_field() {
    let mut c = ready();
    let id = get(&mut c);
    expect_goaway(
        &mut c,
        &headers(id, &[0x88, 0x20], true),
        ErrorCode::COMPRESSION_ERROR,
    );
}

#[test]
fn hpack_5_2_huffman_eos() {
    let mut c = ready();
    let id = get(&mut c);
    // Literal with new name, Huffman name containing EOS.
    expect_goaway(
        &mut c,
        &headers(
            id,
            &[0x88, 0x00, 0x84, 0xff, 0xff, 0xff, 0xff, 0x01, b'v'],
            true,
        ),
        ErrorCode::COMPRESSION_ERROR,
    );
}

#[test]
fn hpack_5_2_huffman_bad_padding() {
    let mut c = ready();
    let id = get(&mut c);
    expect_goaway(
        &mut c,
        &headers(id, &[0x88, 0x00, 0x81, 0x18, 0x01, b'v'], true),
        ErrorCode::COMPRESSION_ERROR,
    );
}

#[test]
fn hpack_5_1_integer_overflow() {
    let mut c = ready();
    let id = get(&mut c);
    expect_goaway(
        &mut c,
        &headers(id, &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01], true),
        ErrorCode::COMPRESSION_ERROR,
    );
}

// --- Hard limits ------------------------------------------------------------

#[test]
fn limit_continuation_flood() {
    let mut c = ready_with(
        Config {
            max_header_list_size: 4096,
            ..Config::default()
        },
        &[],
    );
    let id = get(&mut c);
    c.receive(&raw(kind::HEADERS, 0, id, STATUS_200)).unwrap();
    let chunk = raw(kind::CONTINUATION, 0, id, &[0x88; 1000]);
    for _ in 0..5 {
        c.receive(&chunk).unwrap();
    }
    expect_goaway(&mut c, &chunk, ErrorCode::ENHANCE_YOUR_CALM);
}

#[test]
fn limit_empty_continuation_flood() {
    let mut c = ready();
    let id = get(&mut c);
    c.receive(&raw(kind::HEADERS, 0, id, STATUS_200)).unwrap();
    let mut all = Vec::new();
    for _ in 0..1025 {
        all.extend_from_slice(&raw(kind::CONTINUATION, 0, id, b""));
    }
    expect_goaway(&mut c, &all, ErrorCode::ENHANCE_YOUR_CALM);
}

#[test]
fn limit_empty_data_flood() {
    let mut c = ready();
    let id = get(&mut c);
    expect_ok(&mut c, &headers(id, STATUS_200, false));
    let mut all = Vec::new();
    for _ in 0..1025 {
        all.extend_from_slice(&data(id, b"", false));
    }
    expect_goaway(&mut c, &all, ErrorCode::ENHANCE_YOUR_CALM);
}

#[test]
fn limit_unread_ping_replies() {
    let mut c = ready_with(
        Config {
            max_pending_output: 1000,
            ..Config::default()
        },
        &[],
    );
    let mut pings = Vec::new();
    for _ in 0..100 {
        pings.extend_from_slice(&raw(kind::PING, 0, 0, &[0; 8]));
    }
    // Nobody drains the output: 100 replies of 17 bytes exceed 1000.
    let r = c.receive(&pings);
    assert_eq!(r.unwrap_err().code, ErrorCode::ENHANCE_YOUR_CALM);
}

#[test]
fn limit_header_list_size_resets_only_the_stream() {
    let mut c = ready_with(
        Config {
            max_header_list_size: 200,
            ..Config::default()
        },
        &[],
    );
    let a = get(&mut c);
    let b = get(&mut c);
    let big = block(&[(":status", "200"), ("x-big", &"v".repeat(190))]);
    expect_rst(
        &mut c,
        &headers(a, &big, true),
        a,
        ErrorCode::PROTOCOL_ERROR,
    );
    assert_eq!(body_of(&mut c, a).2, Some(StreamError::HeaderListTooLarge));
    expect_ok(&mut c, &headers(b, STATUS_200, true));
    assert_eq!(body_of(&mut c, b).0, Some(200));
}

#[test]
fn limit_header_field_count() {
    let mut c = ready_with(
        Config {
            max_header_fields: 4,
            ..Config::default()
        },
        &[],
    );
    let id = get(&mut c);
    let mut b = STATUS_200.to_vec();
    b.extend_from_slice(&[0x88 + 0x0e; 4]); // four more fields (index 0x16)
    expect_rst(
        &mut c,
        &headers(id, &b, true),
        id,
        ErrorCode::PROTOCOL_ERROR,
    );
}

#[test]
fn limit_stream_window_exceeded() {
    let mut c = ready_with(
        Config {
            stream_window: 1000,
            ..Config::default()
        },
        &[],
    );
    let id = get(&mut c);
    expect_ok(&mut c, &headers(id, STATUS_200, false));
    expect_rst(
        &mut c,
        &data(id, &[0; 1001], false),
        id,
        ErrorCode::FLOW_CONTROL_ERROR,
    );
}

#[test]
fn transport_close_fails_open_streams_only() {
    let mut c = ready();
    let a = get(&mut c);
    let b = get(&mut c);
    expect_ok(&mut c, &headers(a, STATUS_200, false));
    expect_ok(&mut c, &data(a, b"done", true));
    c.transport_closed();
    assert_eq!(body_of(&mut c, a), (Some(200), b"done".to_vec(), None));
    assert!(matches!(
        body_of(&mut c, b).2,
        Some(StreamError::Connection(ConnError { by_peer: true, .. }))
    ));
}

#[test]
fn bytes_split_anywhere_give_the_same_result() {
    let mut script = settings(&[]);
    script.extend_from_slice(&headers(
        1,
        &block(&[(":status", "200"), ("x-a", "b")]),
        false,
    ));
    let mut p = vec![3];
    p.extend_from_slice(b"hello");
    p.extend_from_slice(&[0; 3]);
    script.extend_from_slice(&raw(kind::DATA, flag::PADDED, 1, &p));
    script.extend_from_slice(&data(1, b" world", true));
    for split in 0..script.len() {
        let mut c = Connection::new(Config::default());
        let h = Headers::new();
        let id = c
            .send_request(
                &RequestHead {
                    method: "GET",
                    scheme: "https",
                    authority: "a",
                    path: "/",
                    headers: &h,
                },
                None,
                false,
            )
            .unwrap();
        c.receive(&script[..split]).unwrap();
        c.receive(&script[split..]).unwrap();
        assert_eq!(
            body_of(&mut c, id),
            (Some(200), b"hello world".to_vec(), None)
        );
    }
}
