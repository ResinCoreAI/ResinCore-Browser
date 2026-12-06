//! HTTP/1.1 message serialization and response parsing (RFC 9112).
//!
//! The parser works on any [`BufRead`], so it can be driven by a socket in
//! production and by an in-memory byte slice in tests and fuzzing. Every
//! limit is enforced before allocation: the peer is treated as hostile.

use std::io::{BufRead, Read};

use crate::{Error, Headers, Method};

/// Hard limits applied while reading a response.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Maximum size of the status line plus all header lines, in bytes.
    pub max_head_bytes: usize,
    /// Maximum number of header fields.
    pub max_headers: usize,
    /// Maximum decoded body size, in bytes.
    pub max_body_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_head_bytes: 64 * 1024,
            max_headers: 128,
            max_body_bytes: 64 * 1024 * 1024,
        }
    }
}

/// Interim (1xx) responses skipped before giving up.
const MAX_INTERIM_RESPONSES: u32 = 8;

/// A parsed status line and header block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResponseHead {
    /// Minor HTTP version (`1` for HTTP/1.1, `0` for HTTP/1.0).
    pub minor_version: u8,
    /// Status code, 100–999.
    pub status: u16,
    /// Reason phrase (may be empty).
    pub reason: String,
    /// Header fields in received order.
    pub headers: Headers,
}

/// How the response body is delimited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BodyKind {
    None,
    Length(u64),
    Chunked,
    UntilEof,
}

/// Serialize a request head. Header names and values were validated by the caller.
pub fn write_request_head(
    method: Method,
    target: &str,
    host_header: &str,
    headers: &Headers,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    out.extend_from_slice(method.as_str().as_bytes());
    out.push(b' ');
    out.extend_from_slice(target.as_bytes());
    out.extend_from_slice(b" HTTP/1.1\r\nHost: ");
    out.extend_from_slice(host_header.as_bytes());
    out.extend_from_slice(b"\r\n");
    for (name, value) in headers.iter() {
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(value.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"\r\n");
    out
}

/// Read one full response (head + decoded body) from `reader`.
///
/// Interim `1xx` responses (other than `101`) are skipped. `method` decides
/// whether a body may be present (`HEAD` never has one).
pub fn read_response<R: BufRead>(
    reader: &mut R,
    method: Method,
    limits: &Limits,
) -> Result<(ResponseHead, Vec<u8>), Error> {
    let mut interim = 0;
    let head = loop {
        let head = read_head(reader, limits)?;
        if (100..200).contains(&head.status) && head.status != 101 {
            interim += 1;
            if interim > MAX_INTERIM_RESPONSES {
                return Err(Error::Protocol("too many 1xx responses"));
            }
            continue;
        }
        break head;
    };
    let kind = body_kind(&head, method)?;
    let body = match kind {
        BodyKind::None => Vec::new(),
        BodyKind::Length(n) => read_exact_body(reader, n, limits)?,
        BodyKind::Chunked => read_chunked(reader, limits)?,
        BodyKind::UntilEof => read_until_eof(reader, limits)?,
    };
    Ok((head, body))
}

/// Read a CRLF- (or bare LF-) terminated line, without the terminator.
/// `budget` is decremented by the bytes consumed.
fn read_line<R: BufRead>(reader: &mut R, budget: &mut usize) -> Result<Vec<u8>, Error> {
    let mut line = Vec::new();
    loop {
        let buf = reader.fill_buf().map_err(Error::Io)?;
        if buf.is_empty() {
            return Err(Error::Protocol("connection closed mid-line"));
        }
        let (found, used) = match buf.iter().position(|&b| b == b'\n') {
            Some(i) => (true, i + 1),
            None => (false, buf.len()),
        };
        if used > *budget {
            return Err(Error::Protocol("header section too large"));
        }
        *budget -= used;
        line.extend_from_slice(&buf[..used]);
        reader.consume(used);
        if found {
            line.pop(); // '\n'
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(line);
        }
    }
}

fn read_head<R: BufRead>(reader: &mut R, limits: &Limits) -> Result<ResponseHead, Error> {
    let mut budget = limits.max_head_bytes;
    let status_line = read_line(reader, &mut budget)?;
    let (minor_version, status, reason) = parse_status_line(&status_line)?;
    let mut headers = Headers::new();
    loop {
        let line = read_line(reader, &mut budget)?;
        if line.is_empty() {
            break;
        }
        if line[0] == b' ' || line[0] == b'\t' {
            return Err(Error::Protocol("obsolete header line folding"));
        }
        if headers.len() >= limits.max_headers {
            return Err(Error::Protocol("too many header fields"));
        }
        let colon = line
            .iter()
            .position(|&b| b == b':')
            .ok_or(Error::Protocol("header line without colon"))?;
        let name = &line[..colon];
        if name.is_empty() || !name.iter().all(|&b| is_tchar(b)) {
            return Err(Error::Protocol("invalid header name"));
        }
        let value = trim_ows(&line[colon + 1..]);
        if value.iter().any(|&b| b == 0 || b == b'\r' || b == b'\n') {
            return Err(Error::Protocol("invalid header value"));
        }
        // Names are tchar (ASCII). Values may carry obs-text; keep them lossless-ish.
        let name = String::from_utf8_lossy(name).into_owned();
        let value = String::from_utf8_lossy(value).into_owned();
        headers.push_unchecked(name, value);
    }
    Ok(ResponseHead {
        minor_version,
        status,
        reason,
        headers,
    })
}

fn parse_status_line(line: &[u8]) -> Result<(u8, u16, String), Error> {
    const BAD: Error = Error::Protocol("malformed status line");
    let rest = line.strip_prefix(b"HTTP/1.").ok_or(BAD)?;
    let (&minor, rest) = rest.split_first().ok_or(BAD)?;
    if !minor.is_ascii_digit() {
        return Err(BAD);
    }
    let rest = rest.strip_prefix(b" ").ok_or(BAD)?;
    if rest.len() < 3 || !rest[..3].iter().all(u8::is_ascii_digit) {
        return Err(BAD);
    }
    let status = rest[..3]
        .iter()
        .fold(0u16, |acc, d| acc * 10 + u16::from(d - b'0'));
    if status < 100 {
        return Err(BAD);
    }
    let reason = match rest.get(3) {
        None => "",
        Some(b' ') => std::str::from_utf8(&rest[4..]).unwrap_or(""),
        Some(_) => return Err(BAD),
    };
    Ok((minor - b'0', status, reason.to_owned()))
}

fn body_kind(head: &ResponseHead, method: Method) -> Result<BodyKind, Error> {
    if method == Method::Head
        || (100..200).contains(&head.status)
        || head.status == 204
        || head.status == 304
    {
        return Ok(BodyKind::None);
    }
    let te: Vec<&str> = head.headers.get_all("transfer-encoding").collect();
    if !te.is_empty() {
        // RFC 9112 §6.3: if chunked is not the final coding, read until close.
        // We do not implement other codings, so anything but exactly
        // "chunked" is rejected rather than misinterpreted.
        let codings: Vec<String> = te
            .iter()
            .flat_map(|v| v.split(','))
            .map(|c| c.trim().to_ascii_lowercase())
            .filter(|c| !c.is_empty())
            .collect();
        return if codings == ["chunked"] {
            Ok(BodyKind::Chunked)
        } else {
            Err(Error::Protocol("unsupported transfer-encoding"))
        };
    }
    let mut length: Option<u64> = None;
    for value in head.headers.get_all("content-length") {
        for part in value.split(',') {
            let part = part.trim();
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) || part.len() > 19 {
                return Err(Error::Protocol("invalid content-length"));
            }
            let n: u64 = part
                .parse()
                .map_err(|_| Error::Protocol("invalid content-length"))?;
            if length.is_some_and(|l| l != n) {
                return Err(Error::Protocol("conflicting content-length"));
            }
            length = Some(n);
        }
    }
    Ok(match length {
        Some(n) => BodyKind::Length(n),
        None => BodyKind::UntilEof,
    })
}

fn read_exact_body<R: Read>(reader: &mut R, n: u64, limits: &Limits) -> Result<Vec<u8>, Error> {
    if n > limits.max_body_bytes as u64 {
        return Err(Error::BodyTooLarge);
    }
    let mut body = Vec::new();
    let got = reader.take(n).read_to_end(&mut body).map_err(Error::Io)?;
    if (got as u64) < n {
        return Err(Error::Protocol("body shorter than content-length"));
    }
    Ok(body)
}

fn read_until_eof<R: Read>(reader: &mut R, limits: &Limits) -> Result<Vec<u8>, Error> {
    let mut body = Vec::new();
    let cap = limits.max_body_bytes as u64 + 1;
    // Over TLS, a close without close_notify surfaces as UnexpectedEof and
    // is an error here: when the close is the only delimiter, an attacker
    // could otherwise truncate the body undetected.
    reader.take(cap).read_to_end(&mut body).map_err(Error::Io)?;
    if body.len() > limits.max_body_bytes {
        return Err(Error::BodyTooLarge);
    }
    Ok(body)
}

fn read_chunked<R: BufRead>(reader: &mut R, limits: &Limits) -> Result<Vec<u8>, Error> {
    let mut body = Vec::new();
    loop {
        let mut budget = 4096;
        let line = read_line(reader, &mut budget)?;
        let size_part = match line.iter().position(|&b| b == b';') {
            Some(i) => &line[..i],
            None => &line[..],
        };
        let size_part = trim_ows(size_part);
        if size_part.is_empty() || size_part.len() > 16 {
            return Err(Error::Protocol("invalid chunk size"));
        }
        let mut size: u64 = 0;
        for &b in size_part {
            let d = (b as char)
                .to_digit(16)
                .ok_or(Error::Protocol("invalid chunk size"))?;
            size = (size << 4) | u64::from(d);
        }
        if size == 0 {
            // Trailer section: read and discard until the empty line.
            let mut budget = limits.max_head_bytes;
            while !read_line(reader, &mut budget)?.is_empty() {}
            return Ok(body);
        }
        if body.len() as u64 + size > limits.max_body_bytes as u64 {
            return Err(Error::BodyTooLarge);
        }
        let before = body.len();
        reader
            .take(size)
            .read_to_end(&mut body)
            .map_err(Error::Io)?;
        if ((body.len() - before) as u64) < size {
            return Err(Error::Protocol("truncated chunk"));
        }
        let mut budget = 2;
        if !read_line(reader, &mut budget)?.is_empty() {
            return Err(Error::Protocol("missing CRLF after chunk"));
        }
    }
}

/// RFC 9110 `tchar`.
pub(crate) fn is_tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}

fn trim_ows(mut s: &[u8]) -> &[u8] {
    while let [b' ' | b'\t', rest @ ..] = s {
        s = rest;
    }
    while let [rest @ .., b' ' | b'\t'] = s {
        s = rest;
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(bytes: &[u8]) -> Result<(ResponseHead, Vec<u8>), Error> {
        read_response(&mut &bytes[..], Method::Get, &Limits::default())
    }

    #[test]
    fn content_length() {
        let (h, b) = parse(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello").unwrap();
        assert_eq!(h.status, 200);
        assert_eq!(h.reason, "OK");
        assert_eq!(b, b"hello");
    }

    #[test]
    fn chunked_with_extensions_and_trailers() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n\
                    5;ext=1\r\nhello\r\n6\r\n world\r\n0\r\nX-Trailer: y\r\n\r\n";
        let (_, b) = parse(raw).unwrap();
        assert_eq!(b, b"hello world");
    }

    #[test]
    fn until_eof_and_bare_lf() {
        let (h, b) = parse(b"HTTP/1.0 200 OK\nServer: x\n\nbody").unwrap();
        assert_eq!(h.minor_version, 0);
        assert_eq!(h.headers.get("server"), Some("x"));
        assert_eq!(b, b"body");
    }

    #[test]
    fn skips_100_continue() {
        let raw = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 204 No Content\r\n\r\n";
        let (h, b) = parse(raw).unwrap();
        assert_eq!(h.status, 204);
        assert!(b.is_empty());
    }

    #[test]
    fn limits_interim_responses() {
        let mut raw = b"HTTP/1.1 100 Continue

"
        .repeat(9);
        raw.extend_from_slice(
            b"HTTP/1.1 200 OK
Content-Length: 0

",
        );
        assert!(parse(&raw).is_err());
    }

    #[test]
    fn head_has_no_body() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n";
        let (_, b) = read_response(&mut &raw[..], Method::Head, &Limits::default()).unwrap();
        assert!(b.is_empty());
    }

    #[test]
    fn rejects_conflicting_lengths() {
        assert!(
            parse(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab").is_err()
        );
        assert!(parse(b"HTTP/1.1 200 OK\r\nContent-Length: 2, 2\r\n\r\nab").is_ok());
        assert!(parse(b"HTTP/1.1 200 OK\r\nContent-Length: +2\r\n\r\nab").is_err());
    }

    #[test]
    fn rejects_smuggling_shapes() {
        assert!(
            parse(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\n\r\n0\r\n\r\n").is_err()
        );
        assert!(parse(b"HTTP/1.1 200 OK\r\n Folded: x\r\n\r\n").is_err());
        assert!(parse(b"HTTP/1.1 200 OK\r\nBad Name: x\r\n\r\n").is_err());
    }

    #[test]
    fn rejects_malformed_status() {
        for raw in [
            &b"HTTP/2 200 OK\r\n\r\n"[..],
            b"HTTP/1.1 20 OK\r\n\r\n",
            b"HTTP/1.1 099\r\n\r\n",
            b"garbage\r\n\r\n",
        ] {
            assert!(parse(raw).is_err(), "{:?}", String::from_utf8_lossy(raw));
        }
    }

    #[test]
    fn enforces_limits() {
        let limits = Limits {
            max_head_bytes: 64,
            max_headers: 1,
            max_body_bytes: 3,
        };
        let p = |b: &[u8]| read_response(&mut &b[..], Method::Get, &limits);
        assert!(p(b"HTTP/1.1 200 OK\r\nA: 1\r\nB: 2\r\n\r\n").is_err());
        assert!(matches!(
            p(b"HTTP/1.1 200 OK\r\nA: 1\r\n\r\nabcd"),
            Err(Error::BodyTooLarge)
        ));
        assert!(matches!(
            p(b"HTTP/1.1 200\r\nContent-Length: 9\r\n\r\n"),
            Err(Error::BodyTooLarge)
        ));
    }

    #[test]
    fn truncated_bodies_error() {
        assert!(parse(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nshort").is_err());
        assert!(parse(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nA\r\nshort").is_err());
        assert!(parse(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n").is_err());
    }

    #[test]
    fn serializes_request() {
        let mut h = Headers::new();
        h.push_unchecked("User-Agent".into(), "t".into());
        let out = write_request_head(Method::Get, "/a?b", "example.com", &h);
        assert_eq!(
            out,
            b"GET /a?b HTTP/1.1\r\nHost: example.com\r\nUser-Agent: t\r\n\r\n"
        );
    }
}
