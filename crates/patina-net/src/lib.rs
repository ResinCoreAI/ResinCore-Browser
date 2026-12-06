//! HTTP client for the Patina browser.
//!
//! Phase 0 scope: HTTP/1.1 `GET`/`HEAD` over plain TCP or TLS (rustls with
//! the `aws-lc-rs` provider, hybrid post-quantum key exchange preferred,
//! and the Mozilla root store from `webpki-roots`), with
//! `Content-Length`, `chunked` and read-until-close framing, redirects, and
//! hard limits on every peer-controlled size. One connection per request
//! (`Connection: close`); blocking I/O, no async runtime (see ADR 0003).
//!
//! ```no_run
//! let client = patina_net::Client::new();
//! let response = client.get("https://example.com/").unwrap();
//! println!("{} {}", response.status, response.text());
//! ```

mod conn;
pub mod http1;

use std::fmt;
use std::io::{self, BufReader, Write};
use std::time::Duration;

use patina_url::{Host, Url};

pub use http1::Limits;

/// The default `User-Agent`.
pub const DEFAULT_USER_AGENT: &str = concat!("ResinCore/", env!("CARGO_PKG_VERSION"));

/// Request methods supported so far.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Method {
    /// `GET`
    Get,
    /// `HEAD`
    Head,
}

impl Method {
    /// The method token.
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Head => "HEAD",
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
    /// Decoded body (transfer coding removed; content coding untouched).
    pub body: Vec<u8>,
    /// URLs visited before `url`, in order.
    pub redirects: Vec<Url>,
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
    InvalidUrl(patina_url::ParseError),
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
        }
    }
}

impl std::error::Error for Error {}

/// A configurable HTTP client. Cheap to create; holds no connections.
#[derive(Clone, Debug)]
pub struct Client {
    user_agent: String,
    limits: Limits,
    max_redirects: u8,
    timeout: Duration,
    https_only: bool,
    allowed_hosts: Option<Vec<String>>,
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
        }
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

    /// Send a request, following redirects.
    pub fn send(&self, mut request: Request) -> Result<Response, Error> {
        let mut redirects = Vec::new();
        loop {
            let (head, body) = self.exchange(&request)?;
            let is_redirect = matches!(head.status, 301 | 302 | 303 | 307 | 308);
            if is_redirect && self.max_redirects > 0 {
                if redirects.len() >= usize::from(self.max_redirects) {
                    return Err(Error::TooManyRedirects);
                }
                let location = head.headers.get("location").ok_or(Error::BadRedirect)?;
                let next = request.url.join(location).map_err(|_| Error::BadRedirect)?;
                if head.status == 303 && request.method != Method::Head {
                    request.method = Method::Get;
                }
                let previous = std::mem::replace(&mut request.url, next);
                redirects.push(previous);
                continue;
            }
            return Ok(Response {
                url: request.url,
                status: head.status,
                reason: head.reason,
                headers: head.headers,
                body,
                redirects,
            });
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

    fn exchange(&self, request: &Request) -> Result<(http1::ResponseHead, Vec<u8>), Error> {
        let url = &request.url;
        let (host_str, port, tls) = self.check_target(url)?;
        let host = url.host().ok_or(Error::Protocol("URL has no host"))?;

        let mut headers = Headers::new();
        headers.push_unchecked("User-Agent".into(), self.user_agent.clone());
        if !request.headers.contains("accept") {
            headers.push_unchecked("Accept".into(), "*/*".into());
        }
        headers.push_unchecked("Accept-Encoding".into(), "identity".into());
        headers.push_unchecked("Connection".into(), "close".into());
        for (n, v) in request.headers.iter() {
            headers.push_unchecked(n.to_owned(), v.to_owned());
        }
        let host_header = match url.port() {
            Some(p) => format!("{host_str}:{p}"),
            None => host_str.clone(),
        };
        // Origin-form request-target: path + query, never the fragment.
        let mut target = url.path_and_query().to_owned();
        if target.is_empty() {
            target.insert(0, '/');
        }
        let head = http1::write_request_head(request.method, &target, &host_header, &headers);

        let mut stream = conn::connect(host, port, tls, self.timeout)?;
        stream.write_all(&head).map_err(Error::Io)?;
        stream.flush().map_err(Error::Io)?;
        let mut reader = BufReader::with_capacity(16 * 1024, stream);
        http1::read_response(&mut reader, request.method, &self.limits)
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
