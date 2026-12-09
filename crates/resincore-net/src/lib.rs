//! HTTP client for the ResinCore browser.
//!
//! Phase 0 scope: HTTP/1.1 `GET`/`HEAD` over plain TCP or TLS (rustls with
//! the `aws-lc-rs` provider, hybrid post-quantum key exchange preferred,
//! and the Mozilla root store from `webpki-roots`), with
//! `Content-Length`, `chunked` and read-until-close framing, redirects, and
//! hard limits on every peer-controlled size. Blocking I/O and no async
//! runtime (see ADR 0003).
//!
//! Phase 1 adds keep-alive (idle connections are kept in a small pool
//! shared by clones of one [`Client`], see [`PoolConfig`]), `gzip` and
//! `deflate` content decoding with decompression-bomb limits (see
//! [`Client::accept_compressed`] and [`decode_content`]), and
//! [`mime::parse_content_type`] for `Content-Type` values.
//!
//! Phase 5 (M5.2, ADR 0030) adds HTTP/2 ([`h2`]: frame codec, HPACK,
//! multiplexed streams with flow control) negotiated through ALPN `h2` on
//! `https`, with fallback to HTTP/1.1, and WebSocket ([`ws`], RFC 6455,
//! through [`Client::websocket`]). Protocol cores are sans-IO; an HTTP/2
//! connection has one reader thread and requests write from their own
//! threads.
//!
//! ```no_run
//! let client = resincore_net::Client::new();
//! let response = client.get("https://example.com/").unwrap();
//! println!("{} {}", response.status, response.text());
//! ```

mod conn;
mod content;
pub mod h2;
pub mod http1;
pub mod mime;
mod pool;
mod sha1;
mod transport;
pub mod ws;
// Phase 3 (design §11, WP-NE).
pub mod cache;
pub mod cookie;
pub mod download;
pub mod hsts;
pub mod orb;
mod service;

use std::fmt;
use std::io::{self, BufRead, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use resincore_url::{Host, Url};

pub use content::decode_content;
pub use cookie::{CookieChange, StoredCookie};
pub use hsts::HstsEntry;
pub use http1::Limits;
pub use pool::PoolConfig;
pub use service::{
    FetchRequest, MemoryStore, NetConfig, NetEvent, NetRefused, NetService, NetStore,
};

use conn::Alpn;
use h2::client::{H2Conn, H2Failure, H2Pool, Lookup};
use http1::{Framing, ResponseHead};
use pool::{Conn, Pool, PoolKey};

/// Redirect bodies up to this size are read and discarded so that the
/// connection can be reused; larger ones close the connection instead.
const REDIRECT_DRAIN_LIMIT: usize = 64 * 1024;

/// The default `User-Agent`.
pub const DEFAULT_USER_AGENT: &str = concat!("ResinCore/", env!("CARGO_PKG_VERSION"));

/// Request methods supported so far.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Method {
    /// `GET`
    Get,
    /// `HEAD`
    Head,
    /// `POST` (phase 3: form submission). The body is set with [`Request::body`].
    Post,
    /// `PUT` (`fetch`, phase 4).
    Put,
    /// `DELETE` (`fetch`).
    Delete,
    /// `PATCH` (`fetch`).
    Patch,
    /// `OPTIONS` (`fetch`).
    Options,
}

impl Method {
    /// The method token.
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Head => "HEAD",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Delete => "DELETE",
            Method::Patch => "PATCH",
            Method::Options => "OPTIONS",
        }
    }

    /// Whether the method is idempotent (RFC 9110 §9.2.2), so a request
    /// that failed before any response arrived may be sent again.
    pub fn is_idempotent(self) -> bool {
        match self {
            Method::Get | Method::Head | Method::Put | Method::Delete | Method::Options => true,
            Method::Post | Method::Patch => false,
        }
    }
}

/// An ordered list of header fields with case-insensitive lookup.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Headers {
    fields: Vec<(String, String)>,
}

impl Headers {
    /// An empty header list.
    pub fn new() -> Self {
        Self::default()
    }

    /// Append a field after validating the name (RFC 9110 token) and value
    /// (no CR, LF or NUL — prevents header injection).
    pub fn push(&mut self, name: &str, value: &str) -> Result<(), Error> {
        if name.is_empty() || !name.bytes().all(http1::is_tchar) {
            return Err(Error::InvalidHeader);
        }
        if value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
            return Err(Error::InvalidHeader);
        }
        self.fields.push((name.to_owned(), value.trim().to_owned()));
        Ok(())
    }

    pub(crate) fn push_unchecked(&mut self, name: String, value: String) {
        self.fields.push((name, value));
    }

    /// First value of `name` (case-insensitive).
    pub fn get(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// All values of `name` in order (case-insensitive).
    pub fn get_all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.fields
            .iter()
            .filter(move |(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Whether `name` is present.
    pub fn contains(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// Iterate `(name, value)` pairs in order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.fields.iter().map(|(n, v)| (n.as_str(), v.as_str()))
    }

    /// Number of fields.
    pub fn len(&self) -> usize {
        self.fields.len()
    }

    /// Whether there are no fields.
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }
}

/// An outgoing request.
#[derive(Clone, Debug)]
pub struct Request {
    /// The method.
    pub method: Method,
    /// The target URL (`http` or `https`).
    pub url: Url,
    headers: Headers,
    /// Request body, sent with `Content-Length` (always present for `POST`).
    body: Option<Vec<u8>>,
}

/// Headers the client manages itself; callers may not set them.
const RESERVED_HEADERS: &[&str] = &["host", "content-length", "transfer-encoding", "connection"];

impl Request {
    /// A request with no extra headers.
    pub fn new(method: Method, url: Url) -> Self {
        Request {
            method,
            url,
            headers: Headers::new(),
            body: None,
        }
    }

    /// A `GET` request.
    pub fn get(url: Url) -> Self {
        Self::new(Method::Get, url)
    }

    /// Add a header. Connection-level headers are rejected.
    pub fn header(mut self, name: &str, value: &str) -> Result<Self, Error> {
        if RESERVED_HEADERS
            .iter()
            .any(|r| r.eq_ignore_ascii_case(name))
        {
            return Err(Error::InvalidHeader);
        }
        self.headers.push(name, value)?;
        Ok(self)
    }

    /// The extra headers set on this request.
    pub fn headers(&self) -> &Headers {
        &self.headers
    }

    /// Set the request body (sent with `Content-Length`).
    pub fn body(mut self, body: Vec<u8>) -> Self {
        self.body = Some(body);
        self
    }

    /// The request body, if any.
    pub fn body_bytes(&self) -> Option<&[u8]> {
        self.body.as_deref()
    }
}

/// A complete response.
#[derive(Clone, Debug)]
pub struct Response {
    /// Final URL after redirects.
    pub url: Url,
    /// Status code.
    pub status: u16,
    /// Reason phrase.
    pub reason: String,
    /// Response headers.
    pub headers: Headers,
    /// Body with the transfer coding removed. Content codings are removed
    /// only when [`content_decoded`](Response::content_decoded) is `true`.
    pub body: Vec<u8>,
    /// URLs visited before `url`, in order.
    pub redirects: Vec<Url>,
    /// Whether the client removed a `Content-Encoding` from `body`.
    /// `headers` always stay as the server sent them, including
    /// `Content-Encoding` and `Content-Length`.
    pub content_decoded: bool,
}

impl Response {
    /// Whether the status is 2xx.
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The body decoded as UTF-8, replacing invalid sequences.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// Network errors.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The URL failed to parse.
    InvalidUrl(resincore_url::ParseError),
    /// Only `http` and `https` are supported.
    UnsupportedScheme(String),
    /// Plain `http` was refused by an HTTPS-only client.
    InsecureScheme,
    /// The host is not in the client's allowlist.
    HostNotAllowed(String),
    /// A header name or value is invalid or reserved.
    InvalidHeader,
    /// Name resolution failed.
    Dns(io::Error),
    /// No address could be connected to.
    Connect(io::Error),
    /// TLS setup failed (e.g. a host name that is not a valid server name).
    Tls(String),
    /// I/O error during the exchange (includes TLS alerts and timeouts).
    Io(io::Error),
    /// The peer violated HTTP/1.1.
    Protocol(&'static str),
    /// The body exceeded [`Limits::max_body_bytes`].
    BodyTooLarge,
    /// More than the allowed number of redirects.
    TooManyRedirects,
    /// A redirect response had no usable `Location`.
    BadRedirect,
    /// Content decoding exceeded [`Limits::max_decompression_ratio`] (past
    /// [`Limits::decompression_ratio_floor`]): a likely decompression bomb.
    DecompressionLimit,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidUrl(e) => write!(f, "invalid URL: {:?}", e.kind),
            Error::UnsupportedScheme(s) => write!(f, "unsupported scheme: {s}"),
            Error::InsecureScheme => f.write_str("plain http is not allowed here"),
            Error::HostNotAllowed(h) => write!(f, "host not allowed: {h}"),
            Error::InvalidHeader => f.write_str("invalid or reserved header"),
            Error::Dns(e) => write!(f, "name resolution failed: {e}"),
            Error::Connect(e) => write!(f, "connection failed: {e}"),
            Error::Tls(e) => write!(f, "TLS error: {e}"),
            Error::Io(e) => write!(f, "I/O error: {e}"),
            Error::Protocol(m) => write!(f, "HTTP protocol error: {m}"),
            Error::BodyTooLarge => f.write_str("response body too large"),
            Error::TooManyRedirects => f.write_str("too many redirects"),
            Error::BadRedirect => f.write_str("redirect without a valid Location"),
            Error::DecompressionLimit => {
                f.write_str("decompressed body exceeds the size ratio limit")
            }
        }
    }
}

impl std::error::Error for Error {}

/// A configurable HTTP client.
///
/// Cheap to create: it opens no connection until the first request, and
/// its keep-alive pool holds nothing until the first connection is
/// returned to it. Clones share the pool; separately created clients do
/// not.
#[derive(Clone, Debug)]
pub struct Client {
    user_agent: String,
    limits: Limits,
    max_redirects: u8,
    timeout: Duration,
    https_only: bool,
    allowed_hosts: Option<Vec<String>>,
    accept_compressed: bool,
    /// `None` = no keep-alive (`Connection: close` on every request).
    pool: Option<Arc<Mutex<Pool>>>,
    /// Offer HTTP/2 through ALPN on `https` (ADR 0030).
    http2: bool,
    /// HTTP/2 connections by origin; `None` with `no_pool` (each request
    /// then gets its own connection, closed after it).
    h2: Option<Arc<H2Pool>>,
}

/// Where a failed exchange stopped.
enum Failure {
    /// Nothing of the response arrived: the write failed, or the
    /// connection reported EOF or an error before the first byte.
    BeforeResponse(Error),
    /// At least one byte of the response arrived.
    AfterFirstByte(Error),
}

/// Result of trying a request over HTTP/2.
enum H2Outcome {
    Done((ResponseHead, Vec<u8>)),
    /// Use HTTP/1.1, on this freshly connected stream if there is one.
    Http1(Option<conn::Stream>),
}

/// Errors that mean a reused connection had already been closed by the
/// server (RFC 9112 §9.3.1 lets it do that at any time).
fn is_stale_connection(e: &Error) -> bool {
    matches!(e, Error::Io(io) if matches!(
        io.kind(),
        io::ErrorKind::UnexpectedEof
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe
    ))
}

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

impl Client {
    /// A client with default settings.
    pub fn new() -> Self {
        Client {
            user_agent: DEFAULT_USER_AGENT.to_owned(),
            limits: Limits::default(),
            max_redirects: 20, // Fetch Standard limit
            timeout: Duration::from_secs(30),
            https_only: false,
            allowed_hosts: None,
            accept_compressed: true,
            pool: Some(Arc::new(Mutex::new(Pool::new(PoolConfig::default())))),
            http2: true,
            h2: Some(Arc::new(H2Pool::default())),
        }
    }

    /// Keep connections alive with a new pool configured by `config`.
    /// Clones made after this call share that pool.
    pub fn pool(mut self, config: PoolConfig) -> Self {
        self.pool = Some(Arc::new(Mutex::new(Pool::new(config))));
        self.h2 = Some(Arc::new(H2Pool::default()));
        self
    }

    /// Disable keep-alive: every request opens a new connection and sends
    /// `Connection: close` (the phase 0 behaviour).
    pub fn no_pool(mut self) -> Self {
        self.pool = None;
        self.h2 = None;
        self
    }

    /// Whether to offer HTTP/2 (ALPN `h2`) on `https`. Defaults to `true`.
    /// Servers that do not choose `h2`, and origins that answer
    /// `HTTP_1_1_REQUIRED`, are spoken to over HTTP/1.1. Cleartext `http`
    /// always uses HTTP/1.1.
    pub fn http2(mut self, yes: bool) -> Self {
        self.http2 = yes;
        self
    }

    /// Whether to ask servers for compressed bodies and decode them.
    /// Defaults to `true`.
    ///
    /// `true`: requests send `Accept-Encoding: gzip, deflate, br`, and a
    /// response body in `gzip`, `x-gzip`, `deflate` or `br` is decoded (see
    /// [`decode_content`] for the rules and limits), setting
    /// [`Response::content_decoded`]. `false`: requests send
    /// `Accept-Encoding: identity` and bodies are returned exactly as
    /// received, whatever `Content-Encoding` says (the updater and
    /// `resincore fetch --raw` use this).
    pub fn accept_compressed(mut self, yes: bool) -> Self {
        self.accept_compressed = yes;
        self
    }

    /// Set the `User-Agent` header value.
    pub fn user_agent(mut self, ua: impl Into<String>) -> Self {
        self.user_agent = ua.into();
        self
    }

    /// Set size limits.
    pub fn limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Maximum redirects to follow (0 disables following).
    pub fn max_redirects(mut self, n: u8) -> Self {
        self.max_redirects = n;
        self
    }

    /// Connect, read and write timeout.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Refuse plain `http`, including on redirects.
    pub fn https_only(mut self, yes: bool) -> Self {
        self.https_only = yes;
        self
    }

    /// Only connect to these hosts (exact, case-insensitive), including on redirects.
    pub fn allowed_hosts<I, S>(mut self, hosts: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.allowed_hosts = Some(
            hosts
                .into_iter()
                .map(|h| h.into().to_ascii_lowercase())
                .collect(),
        );
        self
    }

    /// Parse `url` and `GET` it.
    pub fn get(&self, url: &str) -> Result<Response, Error> {
        let url = Url::parse(url).map_err(Error::InvalidUrl)?;
        self.send(Request::get(url))
    }

    /// Open a WebSocket (RFC 6455) to a `ws:` or `wss:` URL, over
    /// HTTP/1.1. `protocols` are offered in `Sec-WebSocket-Protocol`;
    /// `headers` are added to the handshake (`Origin`, `Cookie`, ...), and
    /// the handshake's own fields are reserved. The same scheme and host
    /// policy as [`Client::send`] applies (`ws:` counts as plain `http`).
    /// Redirects are not followed (WHATWG WebSocket).
    pub fn websocket(
        &self,
        url: &str,
        protocols: &[&str],
        headers: &Headers,
    ) -> Result<ws::WebSocket, Error> {
        let url = Url::parse(url).map_err(Error::InvalidUrl)?;
        let tls = match url.scheme() {
            "wss" => true,
            "ws" if self.https_only => return Err(Error::InsecureScheme),
            "ws" => false,
            other => return Err(Error::UnsupportedScheme(other.to_owned())),
        };
        let host_str = url.host_str().ok_or(Error::Protocol("URL has no host"))?;
        if let Some(allowed) = &self.allowed_hosts {
            if !allowed.iter().any(|a| a.eq_ignore_ascii_case(host_str)) {
                return Err(Error::HostNotAllowed(host_str.to_owned()));
            }
        }
        let port = url
            .port_or_known_default()
            .or(Some(if tls { 443 } else { 80 }))
            .ok_or(Error::Protocol("URL has no port"))?;
        let host = url.host().ok_or(Error::Protocol("URL has no host"))?;
        let mut stream = conn::connect(host, port, tls, self.timeout, Alpn::Http1)?;
        let mut nonce = [0u8; 16];
        conn::random(&mut nonce)?;
        let key = ws::new_key(nonce);
        let host_header = match url.port() {
            Some(p) => format!("{host_str}:{p}"),
            None => host_str.to_owned(),
        };
        let mut target = url.path_and_query().to_owned();
        if target.is_empty() {
            target.insert(0, '/');
        }
        let req = ws::handshake_request(
            &host_header,
            &target,
            &key,
            protocols,
            &self.user_agent,
            headers,
        )
        .map_err(ws::handshake_error)?;
        stream.write_all(&req).map_err(Error::Io)?;
        stream.flush().map_err(Error::Io)?;
        let mut reader = io::BufReader::with_capacity(16 * 1024, stream);
        let head = http1::read_final_head(&mut reader, &self.limits)?;
        let protocol = ws::check_handshake(&head, &key, protocols).map_err(ws::handshake_error)?;
        let leftover = reader.buffer().to_vec();
        let transport = transport::Transport::new(reader.into_inner()).map_err(Error::Io)?;
        transport.set_read_timeout(None).map_err(Error::Io)?;
        Ok(ws::WebSocket::new(
            transport,
            leftover,
            protocol,
            ws::WsLimits::default(),
        ))
    }

    /// Send a request, following redirects.
    pub fn send(&self, mut request: Request) -> Result<Response, Error> {
        let mut redirects = Vec::new();
        loop {
            let (head, body) = self.exchange(&request)?;
            if self.follows_redirect(head.status) {
                if redirects.len() >= usize::from(self.max_redirects) {
                    return Err(Error::TooManyRedirects);
                }
                let location = head.headers.get("location").ok_or(Error::BadRedirect)?;
                let next = request.url.join(location).map_err(|_| Error::BadRedirect)?;
                // Fetch Standard: 303 (not HEAD), and 301/302 after POST, become a bodiless GET.
                let to_get = (head.status == 303 && request.method != Method::Head)
                    || (matches!(head.status, 301 | 302) && request.method == Method::Post);
                if to_get {
                    request.method = Method::Get;
                    request.body = None;
                }
                let previous = std::mem::replace(&mut request.url, next);
                redirects.push(previous);
                continue;
            }
            // Responses without a body (HEAD, 1xx, 204, 304) are never
            // decoded; neither is anything when compression was not asked for.
            let decodable = self.accept_compressed
                && request.method != Method::Head
                && !matches!(head.status, 100..=199 | 204 | 304);
            let (body, content_decoded) = if decodable {
                match decode_content(&head.headers, &body, &self.limits)? {
                    Some(decoded) => (decoded, true),
                    None => (body, false),
                }
            } else {
                (body, false)
            };
            return Ok(Response {
                url: request.url,
                status: head.status,
                reason: head.reason,
                headers: head.headers,
                body,
                redirects,
                content_decoded,
            });
        }
    }

    /// Whether this client asks for and decodes compressed bodies (see
    /// [`Client::accept_compressed`]).
    pub fn accepts_compressed(&self) -> bool {
        self.accept_compressed
    }

    /// Whether a response with `status` is a redirect this client follows.
    fn follows_redirect(&self, status: u16) -> bool {
        self.max_redirects > 0 && matches!(status, 301 | 302 | 303 | 307 | 308)
    }

    /// The `Accept-Encoding` request value.
    fn accept_encoding(&self) -> &'static str {
        if self.accept_compressed {
            content::ACCEPT_COMPRESSED
        } else {
            "identity"
        }
    }

    fn check_target(&self, url: &Url) -> Result<(String, u16, bool), Error> {
        let tls = match url.scheme() {
            "https" => true,
            "http" if self.https_only => return Err(Error::InsecureScheme),
            "http" => false,
            other => return Err(Error::UnsupportedScheme(other.to_owned())),
        };
        let host = url.host_str().ok_or(Error::Protocol("URL has no host"))?;
        if let Some(allowed) = &self.allowed_hosts {
            if !allowed.iter().any(|a| a.eq_ignore_ascii_case(host)) {
                return Err(Error::HostNotAllowed(host.to_owned()));
            }
        }
        let port = url
            .port_or_known_default()
            .ok_or(Error::Protocol("URL has no port"))?;
        Ok((host.to_owned(), port, tls))
    }

    /// One request/response exchange (no redirect handling): over HTTP/2
    /// when the origin speaks it, otherwise on a pooled HTTP/1.1 connection
    /// when one is available.
    fn exchange(&self, request: &Request) -> Result<(ResponseHead, Vec<u8>), Error> {
        let url = &request.url;
        // Policy is checked before any checkout: a refused target can never
        // obtain a pooled connection.
        let (host_str, port, tls) = self.check_target(url)?;
        let host = url.host().ok_or(Error::Protocol("URL has no host"))?;
        let key = PoolKey {
            tls,
            host: host_str.to_ascii_lowercase(),
            port,
        };
        let mut fresh = None;
        if tls && self.http2 {
            match self.exchange_h2(request, &key, host, &host_str)? {
                H2Outcome::Done(r) => return Ok(r),
                H2Outcome::Http1(stream) => fresh = stream.map(Conn::new),
            }
        }
        let head = self.request_head(request, &host_str);
        let pool = self.pool.as_deref();

        let mut retried = false;
        loop {
            let pooled = match pool {
                Some(p) if !retried && fresh.is_none() => pool::checkout(p, &key),
                _ => None,
            };
            let reused = pooled.is_some();
            let mut conn = match (fresh.take(), pooled) {
                (Some(c), _) => c,
                (None, Some(c)) => {
                    if c.reader.get_ref().set_timeouts(self.timeout).is_err() {
                        continue; // drop it and look for another
                    }
                    c
                }
                (None, None) => {
                    Conn::new(conn::connect(host, port, tls, self.timeout, Alpn::Http1)?)
                }
            };
            match self.round_trip(&mut conn, &head, request.method) {
                Ok((response, body, reusable)) => {
                    if let (true, Some(p)) = (reusable, pool) {
                        let server_timeout = http1::keep_alive_timeout(&response.headers);
                        pool::checkin(p, key, conn, server_timeout);
                    }
                    return Ok((response, body));
                }
                // RFC 9110 §9.2.2 / RFC 9112 §9.3.1: a reused connection the
                // server already closed fails before any response byte; an
                // idempotent request is sent once more on a new connection.
                Err(Failure::BeforeResponse(e))
                    if reused
                        && !retried
                        && request.method.is_idempotent()
                        && is_stale_connection(&e) =>
                {
                    retried = true;
                }
                Err(Failure::BeforeResponse(e) | Failure::AfterFirstByte(e)) => return Err(e),
            }
        }
    }

    /// Try `request` over HTTP/2. Falls back (`H2Outcome::Http1`) when the
    /// origin speaks only HTTP/1.1, handing over the connection ALPN just
    /// settled on, if any.
    fn exchange_h2(
        &self,
        request: &Request,
        key: &PoolKey,
        host: &Host,
        host_str: &str,
    ) -> Result<H2Outcome, Error> {
        let mut attempts = 0;
        loop {
            attempts += 1;
            if attempts > 3 {
                return Err(Error::Protocol("HTTP/2 request refused repeatedly"));
            }
            let conn = match self.h2.as_deref().map(|p| p.get(key, self.timeout)) {
                Some(Lookup::Http1) => return Ok(H2Outcome::Http1(None)),
                Some(Lookup::Ready(c)) => c,
                lookup @ (Some(Lookup::Connect) | None) => {
                    let registry = if lookup.is_some() {
                        self.h2.as_deref()
                    } else {
                        None
                    };
                    let stream =
                        match conn::connect(host, key.port, true, self.timeout, Alpn::H2AndHttp1) {
                            Ok(s) => s,
                            Err(e) => {
                                if let Some(p) = registry {
                                    p.abandon(key);
                                }
                                return Err(e);
                            }
                        };
                    if !stream.is_h2() {
                        if let Some(p) = registry {
                            p.http1(key);
                        }
                        return Ok(H2Outcome::Http1(Some(stream)));
                    }
                    let idle = self.pool_idle_timeout();
                    let started = transport::Transport::new(stream)
                        .map_err(Error::Io)
                        .and_then(|t| H2Conn::start(t, self.h2_config(), idle));
                    let c = match started {
                        Ok(c) => Arc::new(c),
                        Err(e) => {
                            if let Some(p) = registry {
                                p.abandon(key);
                            }
                            return Err(e);
                        }
                    };
                    if let Some(p) = registry {
                        p.ready(key, c.clone());
                    }
                    c
                }
            };
            match self.h2_round_trip(&conn, request, host_str) {
                Ok(r) => return Ok(H2Outcome::Done(r)),
                Err(H2Failure::Refused) => {}
                Err(H2Failure::LostBeforeResponse(e)) => {
                    if !request.method.is_idempotent() {
                        return Err(e);
                    }
                }
                Err(H2Failure::Http1Required) => {
                    if let Some(p) = self.h2.as_deref() {
                        p.http1(key);
                    }
                    return Ok(H2Outcome::Http1(None));
                }
                Err(H2Failure::Failed(e)) => return Err(e),
            }
            if let Some(p) = self.h2.as_deref() {
                if !conn.is_usable() {
                    p.remove(key, &conn);
                }
            }
        }
    }

    fn h2_config(&self) -> h2::Config {
        h2::Config {
            max_header_list_size: u32::try_from(self.limits.max_head_bytes).unwrap_or(u32::MAX),
            max_header_fields: self.limits.max_headers,
            ..h2::Config::default()
        }
    }

    fn pool_idle_timeout(&self) -> Duration {
        match &self.pool {
            Some(p) => pool::idle_timeout(p),
            None => Duration::from_secs(5),
        }
    }

    /// One request on an HTTP/2 connection.
    fn h2_round_trip(
        &self,
        conn: &H2Conn,
        request: &Request,
        host_str: &str,
    ) -> Result<(ResponseHead, Vec<u8>), H2Failure> {
        let url = &request.url;
        let mut headers = Headers::new();
        headers.push_unchecked("user-agent".into(), self.user_agent.clone());
        if !request.headers.contains("accept") {
            headers.push_unchecked("accept".into(), "*/*".into());
        }
        headers.push_unchecked("accept-encoding".into(), self.accept_encoding().into());
        for (n, v) in request.headers.iter() {
            headers.push_unchecked(n.to_owned(), v.to_owned());
        }
        let body = match (&request.body, request.method) {
            (Some(b), _) => Some(b.clone()),
            (None, Method::Post) => Some(Vec::new()),
            (None, _) => None,
        };
        if let Some(b) = &body {
            headers.push_unchecked("content-length".into(), b.len().to_string());
        }
        let authority = match url.port() {
            Some(p) => format!("{host_str}:{p}"),
            None => host_str.to_owned(),
        };
        let mut path = url.path_and_query().to_owned();
        if path.is_empty() {
            path.insert(0, '/');
        }
        let head = h2::RequestHead {
            method: request.method.as_str(),
            scheme: url.scheme(),
            authority: &authority,
            path: &path,
            headers: &headers,
        };
        let is_head = request.method == Method::Head;
        // A redirect body is never shown: the stream is cancelled at the head.
        let (response, body) = conn.request(
            &head,
            body,
            is_head,
            &|status| self.follows_redirect(status),
            self.timeout,
            self.limits.max_body_bytes,
        )?;
        Ok((
            ResponseHead {
                // HTTP/2 has no minor version; 1 keeps HTTP/1.1 semantics
                // (persistent) for code that looks at it.
                minor_version: 1,
                status: response.status,
                reason: String::new(),
                headers: response.headers,
            },
            body,
        ))
    }

    /// Write `head` and read the response. Returns the head, the body (empty
    /// for a redirect this client follows) and whether the connection may be
    /// returned to the pool.
    fn round_trip(
        &self,
        conn: &mut Conn,
        head: &[u8],
        method: Method,
    ) -> Result<(ResponseHead, Vec<u8>, bool), Failure> {
        let before = |e| Failure::BeforeResponse(Error::Io(e));
        let stream = conn.reader.get_mut();
        stream.write_all(head).map_err(before)?;
        stream.flush().map_err(before)?;
        match conn.reader.fill_buf() {
            Ok([]) => {
                return Err(before(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "connection closed before the response",
                )));
            }
            Ok(_) => {}
            Err(e) => return Err(before(e)),
        }

        let after = Failure::AfterFirstByte;
        let response = http1::read_final_head(&mut conn.reader, &self.limits).map_err(after)?;
        let framing = http1::framing(&response, method).map_err(after)?;
        let mut reusable = http1::reusable(&response, framing);
        let body = if self.follows_redirect(response.status) {
            // The body is never shown. Drain a small one so the connection
            // can be reused; otherwise just close it.
            let small = match framing {
                Framing::NoBody | Framing::Chunked => true,
                Framing::ContentLength(n) => n <= REDIRECT_DRAIN_LIMIT as u64,
                Framing::UntilClose => false,
            };
            let limits = Limits {
                max_body_bytes: self.limits.max_body_bytes.min(REDIRECT_DRAIN_LIMIT),
                ..self.limits
            };
            reusable =
                reusable && small && http1::read_body(&mut conn.reader, framing, &limits).is_ok();
            Vec::new()
        } else {
            http1::read_body(&mut conn.reader, framing, &self.limits).map_err(after)?
        };
        conn.requests = conn.requests.saturating_add(1);
        // Bytes after the response belong to no request: never reuse then.
        let reusable = reusable
            && self.pool.is_some()
            && conn.reader.buffer().is_empty()
            && conn.reader.get_mut().tls_drained();
        Ok((response, body, reusable))
    }

    /// Serialize the request head for `request`, followed by its body if it has one.
    fn request_head(&self, request: &Request, host_str: &str) -> Vec<u8> {
        let url = &request.url;
        let mut headers = Headers::new();
        headers.push_unchecked("User-Agent".into(), self.user_agent.clone());
        if !request.headers.contains("accept") {
            headers.push_unchecked("Accept".into(), "*/*".into());
        }
        headers.push_unchecked("Accept-Encoding".into(), self.accept_encoding().into());
        if self.pool.is_none() {
            headers.push_unchecked("Connection".into(), "close".into());
        }
        for (n, v) in request.headers.iter() {
            headers.push_unchecked(n.to_owned(), v.to_owned());
        }
        let body = match (&request.body, request.method) {
            (Some(b), _) => Some(b.as_slice()),
            (None, Method::Post) => Some(&[][..]),
            (None, _) => None,
        };
        if let Some(b) = body {
            headers.push_unchecked("Content-Length".into(), b.len().to_string());
        }
        let host_header = match url.port() {
            Some(p) => format!("{host_str}:{p}"),
            None => host_str.to_owned(),
        };
        // Origin-form request-target: path + query, never the fragment.
        let mut target = url.path_and_query().to_owned();
        if target.is_empty() {
            target.insert(0, '/');
        }
        let mut head = http1::write_request_head(request.method, &target, &host_header, &headers);
        if let Some(b) = body {
            head.extend_from_slice(b);
        }
        head
    }
}

/// Server name used for TLS SNI and certificate verification.
pub(crate) fn tls_server_name(
    host: &Host,
) -> Result<rustls::pki_types::ServerName<'static>, Error> {
    use rustls::pki_types::{IpAddr, ServerName};
    match host {
        Host::Domain(d) => ServerName::try_from(d.clone()).map_err(|e| Error::Tls(e.to_string())),
        Host::Ipv4(a) => Ok(ServerName::IpAddress(IpAddr::from(std::net::IpAddr::V4(
            *a,
        )))),
        Host::Ipv6(a) => Ok(ServerName::IpAddress(IpAddr::from(std::net::IpAddr::V6(
            *a,
        )))),
        Host::Opaque(_) | Host::Empty => Err(Error::Tls("no server name".into())),
    }
}
