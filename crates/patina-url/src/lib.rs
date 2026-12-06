//! WHATWG URL Standard parser (<https://url.spec.whatwg.org>).
//!
//! This crate implements the URL Standard's *basic URL parser* state machine
//! and URL serializer with no external dependencies and no `unsafe` code.
//!
//! # Scope
//!
//! * The full parser state machine: schemes, the special schemes (`http`,
//!   `https`, `ws`, `wss`, `ftp`, `file`) and their default ports, authority
//!   with userinfo, ports, paths with the standard percent-encode sets and
//!   `.` / `..` segment handling (including `%2e` forms), Windows drive
//!   letters in `file:` URLs, queries (special-query encode set for special
//!   schemes), fragments, opaque paths (`mailto:`, `data:`, ...), relative
//!   resolution against a base ([`Url::join`]), tab/newline stripping,
//!   leading/trailing C0-control-or-space trimming and backslash handling
//!   for special schemes.
//! * The host parser: domains (percent-decoded, IDNA-processed, forbidden
//!   domain code point checks), IPv4 including the legacy number forms
//!   (`0x7f.1`, `0177.0.0.1`, `2130706433`), IPv6 with `::` compression and
//!   embedded IPv4, and opaque hosts for non-special schemes.
//! * Origins ([`Url::origin`]).
//!
//! # Known gaps
//!
//! * **IDNA is reduced.** All-ASCII domains are simply ASCII-lowercased, as
//!   the URL Standard requires. For domains containing non-ASCII code points,
//!   domain-to-ASCII performs ASCII and Unicode lowercasing, maps full-width
//!   ASCII forms, mathematical alphanumeric Latin letters/digits and
//!   ideographic full stops, drops a small set of default-ignorable code
//!   points, rejects a small set of disallowed code points, validates `xn--`
//!   labels and Punycode-encodes non-ASCII labels. It does **not** include
//!   the full UTS #46 mapping table, NFC normalization, the Bidi rule or
//!   detection of unassigned code points.
//!   Common internationalized domains (e.g. `ไทย.com` → `xn--o3cw4h.com`,
//!   `bücher.de` → `xn--bcher-kva.de`) work; inputs that depend on
//!   compatibility mappings (e.g. `ﬁ` → `fi`) or normalization may differ
//!   from browsers.
//! * Only UTF-8 query encoding is supported (no legacy document encodings).
//! * There are no setters (the "state override" paths of the parser are not
//!   implemented) and validation errors that do not cause failure are not
//!   reported.
//!
//! # Example
//!
//! ```
//! use patina_url::{Host, Url};
//!
//! let base = Url::parse("https://example.com:8443/a/b?x#y").unwrap();
//! let url = base.join("../c?q=1").unwrap();
//! assert_eq!(url.as_str(), "https://example.com:8443/c?q=1");
//! assert_eq!(url.host_str(), Some("example.com"));
//! assert_eq!(url.port(), Some(8443));
//! assert_eq!(url.path(), "/c");
//! assert_eq!(url.query(), Some("q=1"));
//!
//! let v6 = Url::parse("http://[::1]/").unwrap();
//! assert_eq!(v6.host_str(), Some("[::1]"));
//! assert!(matches!(v6.host(), Some(Host::Ipv6(_))));
//! assert_eq!(v6.port_or_known_default(), Some(80));
//! ```

use std::fmt;
use std::hash::{Hash, Hasher};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

mod host;
mod idna;
mod parser;
mod percent_encoding;
mod punycode;

/// A parsed, serialized URL record.
///
/// The URL is stored as its serialization plus component offsets, so all
/// accessors are cheap slices. Equality and hashing use the serialization.
#[derive(Clone)]
pub struct Url {
    serialization: String,
    /// Index of the `:` that ends the scheme.
    scheme_end: usize,
    /// Byte range of the username (empty if none).
    username: (usize, usize),
    /// Byte range of the password, if non-empty.
    password: Option<(usize, usize)>,
    /// Byte range of the serialized host (empty if no host).
    host_range: (usize, usize),
    host: Option<Host>,
    /// Explicit, non-default port.
    port: Option<u16>,
    /// Start of the path serialization.
    path_start: usize,
    /// Index of the `?` that starts the query, if any.
    query_start: Option<usize>,
    /// Index of the `#` that starts the fragment, if any.
    fragment_start: Option<usize>,
    opaque_path: bool,
}

/// The host of a URL.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Host {
    /// A domain (ASCII, lowercased, punycode-encoded).
    Domain(String),
    /// An IPv4 address.
    Ipv4(Ipv4Addr),
    /// An IPv6 address.
    Ipv6(Ipv6Addr),
    /// An opaque host (non-special schemes).
    Opaque(String),
    /// The empty host (e.g. `file:///`).
    Empty,
}

impl fmt::Display for Host {
    /// Serializes the host as in a URL (IPv6 addresses get brackets).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut s = String::new();
        host::serialize_host(self, &mut s);
        f.write_str(&s)
    }
}

/// Why a URL failed to parse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    /// What went wrong.
    pub kind: ParseErrorKind,
}

/// Kinds of URL parse failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ParseErrorKind {
    /// No scheme and no base URL (or the base URL has an opaque path).
    MissingSchemeNonRelativeUrl,
    /// Invalid host (e.g. a forbidden host code point in an opaque host).
    InvalidHost,
    /// Invalid port (non-digit characters or out of range).
    InvalidPort,
    /// Other failure.
    Other,
    /// A special URL, or a URL with credentials, has an empty host.
    EmptyHost,
    /// The host looked like an IPv4 address but is not a valid one.
    InvalidIpv4Address,
    /// The bracketed host is not a valid IPv6 address.
    InvalidIpv6Address,
    /// The domain contains a forbidden domain code point.
    InvalidDomainCharacter,
    /// The domain failed IDNA processing (domain to ASCII).
    IdnaError,
}

impl fmt::Display for ParseErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ParseErrorKind::MissingSchemeNonRelativeUrl => "relative URL without a base",
            ParseErrorKind::InvalidHost => "invalid host",
            ParseErrorKind::InvalidPort => "invalid port number",
            ParseErrorKind::Other => "invalid URL",
            ParseErrorKind::EmptyHost => "empty host",
            ParseErrorKind::InvalidIpv4Address => "invalid IPv4 address",
            ParseErrorKind::InvalidIpv6Address => "invalid IPv6 address",
            ParseErrorKind::InvalidDomainCharacter => "invalid domain character",
            ParseErrorKind::IdnaError => "invalid international domain name",
        })
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.kind, f)
    }
}

impl std::error::Error for ParseError {}

impl From<ParseErrorKind> for ParseError {
    fn from(kind: ParseErrorKind) -> Self {
        ParseError { kind }
    }
}

/// The origin of a URL (<https://html.spec.whatwg.org/#concept-origin>).
#[derive(Clone, Debug)]
pub enum Origin {
    /// An opaque origin. Opaque origins are never same-origin with anything,
    /// including other opaque origins.
    Opaque,
    /// A tuple origin.
    Tuple {
        /// The scheme.
        scheme: String,
        /// The host.
        host: Host,
        /// The explicit non-default port, if any.
        port: Option<u16>,
    },
}

impl Origin {
    /// Whether this is an opaque origin.
    pub fn is_opaque(&self) -> bool {
        matches!(self, Origin::Opaque)
    }

    /// The "same origin" check. Always `false` if either origin is opaque.
    pub fn same_origin(&self, other: &Origin) -> bool {
        match (self, other) {
            (
                Origin::Tuple { scheme, host, port },
                Origin::Tuple {
                    scheme: s2,
                    host: h2,
                    port: p2,
                },
            ) => scheme == s2 && host == h2 && port == p2,
            _ => false,
        }
    }

    /// The ASCII serialization of the origin (`"null"` when opaque).
    pub fn ascii_serialization(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for Origin {
    /// Writes the ASCII serialization of the origin.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Origin::Opaque => f.write_str("null"),
            Origin::Tuple { scheme, host, port } => {
                write!(f, "{scheme}://{host}")?;
                if let Some(port) = port {
                    write!(f, ":{port}")?;
                }
                Ok(())
            }
        }
    }
}

impl Url {
    /// Parse an absolute URL string.
    pub fn parse(input: &str) -> Result<Url, ParseError> {
        parser::parse(input, None).map(parser::Record::into_url)
    }
    /// Parse `input` relative to `self`.
    pub fn join(&self, input: &str) -> Result<Url, ParseError> {
        let base = parser::Record::from_url(self);
        parser::parse(input, Some(&base)).map(parser::Record::into_url)
    }
    /// The full serialization.
    pub fn as_str(&self) -> &str {
        &self.serialization
    }
    /// Scheme without the trailing `:`, lowercase.
    pub fn scheme(&self) -> &str {
        &self.serialization[..self.scheme_end]
    }
    /// Whether the scheme is a special scheme (`http`, `https`, `ws`, `wss`,
    /// `ftp` or `file`).
    pub fn is_special(&self) -> bool {
        parser::is_special_scheme(self.scheme())
    }
    /// The percent-encoded username (empty if none).
    pub fn username(&self) -> &str {
        &self.serialization[self.username.0..self.username.1]
    }
    /// The percent-encoded password, if non-empty.
    pub fn password(&self) -> Option<&str> {
        self.password.map(|(s, e)| &self.serialization[s..e])
    }
    /// Host, if any.
    ///
    /// `file:` URLs without a host return `Some(&Host::Empty)`; URLs with no
    /// authority at all (e.g. `mailto:x`) return `None`.
    pub fn host(&self) -> Option<&Host> {
        self.host.as_ref()
    }
    /// Serialized host (`[::1]` for IPv6), if any.
    ///
    /// The empty host serializes as `Some("")`.
    pub fn host_str(&self) -> Option<&str> {
        self.host
            .as_ref()
            .map(|_| &self.serialization[self.host_range.0..self.host_range.1])
    }
    /// Explicit port (`None` if absent or equal to the scheme default).
    pub fn port(&self) -> Option<u16> {
        self.port
    }
    /// Explicit port, else the special-scheme default.
    pub fn port_or_known_default(&self) -> Option<u16> {
        self.port.or_else(|| parser::default_port(self.scheme()))
    }
    /// Serialized path.
    ///
    /// For URLs with an opaque path (e.g. `mailto:`), this is the opaque path
    /// itself, which does not start with `/`.
    pub fn path(&self) -> &str {
        let end = self
            .query_start
            .or(self.fragment_start)
            .unwrap_or(self.serialization.len());
        &self.serialization[self.path_start..end]
    }
    /// The path followed by `?` and the query if there is one, without the
    /// fragment. For special URLs this is the HTTP request-target in
    /// origin-form.
    pub fn path_and_query(&self) -> &str {
        let end = self.fragment_start.unwrap_or(self.serialization.len());
        &self.serialization[self.path_start..end]
    }
    /// Whether the URL has an opaque path (e.g. `mailto:`, `data:`).
    pub fn has_opaque_path(&self) -> bool {
        self.opaque_path
    }
    /// Query without `?`.
    pub fn query(&self) -> Option<&str> {
        let start = self.query_start? + 1;
        let end = self.fragment_start.unwrap_or(self.serialization.len());
        Some(&self.serialization[start..end])
    }
    /// Fragment without `#`.
    pub fn fragment(&self) -> Option<&str> {
        self.fragment_start.map(|i| &self.serialization[i + 1..])
    }
    /// The serialization without the fragment (the "exclude fragment" flag of
    /// the URL serializer).
    pub fn as_str_without_fragment(&self) -> &str {
        &self.serialization[..self.fragment_start.unwrap_or(self.serialization.len())]
    }
    /// The URL's origin.
    ///
    /// `http`, `https`, `ws`, `wss` and `ftp` URLs have tuple origins;
    /// `blob:` URLs take the origin of the URL in their path when that is
    /// `http` or `https`; everything else (including `file:`) is opaque.
    pub fn origin(&self) -> Origin {
        match self.scheme() {
            "http" | "https" | "ws" | "wss" | "ftp" => Origin::Tuple {
                scheme: self.scheme().to_owned(),
                host: self.host.clone().unwrap_or(Host::Empty),
                port: self.port,
            },
            "blob" => match Url::parse(self.path()) {
                Ok(inner) if matches!(inner.scheme(), "http" | "https") => inner.origin(),
                _ => Origin::Opaque,
            },
            _ => Origin::Opaque,
        }
    }
}

impl PartialEq for Url {
    fn eq(&self, other: &Self) -> bool {
        self.serialization == other.serialization
    }
}

impl Eq for Url {}

impl Hash for Url {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.serialization.hash(state);
    }
}

impl FromStr for Url {
    type Err = ParseError;
    /// Equivalent to [`Url::parse`].
    fn from_str(s: &str) -> Result<Url, ParseError> {
        Url::parse(s)
    }
}

impl AsRef<str> for Url {
    fn as_ref(&self) -> &str {
        &self.serialization
    }
}

impl From<Url> for String {
    fn from(url: Url) -> String {
        url.serialization
    }
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.serialization)
    }
}

impl fmt::Debug for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Url({:?})", self.serialization)
    }
}

#[cfg(test)]
mod tests;
