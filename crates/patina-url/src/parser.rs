//! The basic URL parser state machine (<https://url.spec.whatwg.org/#concept-basic-url-parser>)
//! and the URL serializer.

use crate::host::{parse_host, serialize_host};
use crate::percent_encoding::{self as pe, encode_char, encode_str};
use crate::{Host, ParseError, ParseErrorKind, Url};
use std::fmt::Write as _;

/// A URL's path: either opaque or a list of segments.
#[derive(Clone, Debug)]
pub(crate) enum Path {
    /// An opaque path (e.g. `mailto:user@example.com`).
    Opaque(String),
    /// A list of path segments.
    List(Vec<String>),
}

/// A URL record, used while parsing.
#[derive(Clone, Debug)]
pub(crate) struct Record {
    pub(crate) scheme: String,
    pub(crate) username: String,
    pub(crate) password: String,
    pub(crate) host: Option<Host>,
    pub(crate) port: Option<u16>,
    pub(crate) path: Path,
    pub(crate) query: Option<String>,
    pub(crate) fragment: Option<String>,
}

impl Record {
    fn new() -> Self {
        Record {
            scheme: String::new(),
            username: String::new(),
            password: String::new(),
            host: None,
            port: None,
            path: Path::List(Vec::new()),
            query: None,
            fragment: None,
        }
    }

    fn is_special(&self) -> bool {
        is_special_scheme(&self.scheme)
    }

    fn has_opaque_path(&self) -> bool {
        matches!(self.path, Path::Opaque(_))
    }

    fn segments(&mut self) -> &mut Vec<String> {
        if let Path::Opaque(_) = self.path {
            // Unreachable by construction; recover with a list path.
            self.path = Path::List(Vec::new());
        }
        match &mut self.path {
            Path::List(v) => v,
            Path::Opaque(_) => unreachable!(),
        }
    }

    fn opaque_path(&mut self) -> &mut String {
        if let Path::List(_) = self.path {
            self.path = Path::Opaque(String::new());
        }
        match &mut self.path {
            Path::Opaque(s) => s,
            Path::List(_) => unreachable!(),
        }
    }

    /// The "shorten a URL's path" algorithm.
    fn shorten_path(&mut self) {
        let is_file = self.scheme == "file";
        let segments = self.segments();
        if is_file && segments.len() == 1 && is_normalized_windows_drive_letter(&segments[0]) {
            return;
        }
        segments.pop();
    }

    /// Rebuild a record from a parsed [`Url`] (used as a base for `join`).
    pub(crate) fn from_url(url: &Url) -> Record {
        let path = if url.opaque_path {
            Path::Opaque(url.path().to_owned())
        } else {
            let p = url.path();
            if p.is_empty() {
                Path::List(Vec::new())
            } else {
                Path::List(p[1..].split('/').map(str::to_owned).collect())
            }
        };
        Record {
            scheme: url.scheme().to_owned(),
            username: url.username().to_owned(),
            password: url.password().unwrap_or("").to_owned(),
            host: url.host.clone(),
            port: url.port,
            path,
            query: url.query().map(str::to_owned),
            fragment: url.fragment().map(str::to_owned),
        }
    }

    /// Serialize the record into a [`Url`] with component offsets.
    pub(crate) fn into_url(self) -> Url {
        let mut s = String::with_capacity(
            self.scheme.len()
                + self.username.len()
                + self.password.len()
                + 16
                + self.query.as_ref().map_or(0, String::len)
                + self.fragment.as_ref().map_or(0, String::len),
        );
        s.push_str(&self.scheme);
        let scheme_end = s.len();
        s.push(':');
        let mut username = (s.len(), s.len());
        let mut password = None;
        let mut host_range = (s.len(), s.len());
        if let Some(host) = &self.host {
            s.push_str("//");
            username = (s.len(), s.len());
            if !self.username.is_empty() || !self.password.is_empty() {
                s.push_str(&self.username);
                username.1 = s.len();
                if !self.password.is_empty() {
                    s.push(':');
                    let start = s.len();
                    s.push_str(&self.password);
                    password = Some((start, s.len()));
                }
                s.push('@');
            }
            let start = s.len();
            serialize_host(host, &mut s);
            host_range = (start, s.len());
            if let Some(port) = self.port {
                let _ = write!(s, ":{port}");
            }
        }
        let opaque_path = self.has_opaque_path();
        match &self.path {
            Path::Opaque(p) => s.push_str(p),
            Path::List(segments) => {
                if self.host.is_none() && segments.len() > 1 && segments[0].is_empty() {
                    s.push_str("/.");
                }
            }
        }
        let path_start = if opaque_path { scheme_end + 1 } else { s.len() };
        if let Path::List(segments) = &self.path {
            for seg in segments {
                s.push('/');
                s.push_str(seg);
            }
        }
        let mut query_start = None;
        if let Some(q) = &self.query {
            query_start = Some(s.len());
            s.push('?');
            s.push_str(q);
        }
        let mut fragment_start = None;
        if let Some(f) = &self.fragment {
            fragment_start = Some(s.len());
            s.push('#');
            s.push_str(f);
        }
        Url {
            serialization: s,
            scheme_end,
            username,
            password,
            host_range,
            host: self.host,
            port: self.port,
            path_start,
            query_start,
            fragment_start,
            opaque_path,
        }
    }
}

/// Whether `scheme` is a special scheme.
pub(crate) fn is_special_scheme(scheme: &str) -> bool {
    matches!(scheme, "http" | "https" | "ws" | "wss" | "ftp" | "file")
}

/// The default port of a special scheme.
pub(crate) fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        "ftp" => Some(21),
        _ => None,
    }
}

fn is_windows_drive_letter(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 2 && b[0].is_ascii_alphabetic() && (b[1] == b':' || b[1] == b'|')
}

fn is_normalized_windows_drive_letter(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

/// "starts with a Windows drive letter" applied to a code point slice.
fn starts_with_windows_drive_letter(s: &[char]) -> bool {
    s.len() >= 2
        && s[0].is_ascii_alphabetic()
        && (s[1] == ':' || s[1] == '|')
        && (s.len() == 2 || matches!(s[2], '/' | '\\' | '?' | '#'))
}

fn is_single_dot(s: &str) -> bool {
    s == "." || s.eq_ignore_ascii_case("%2e")
}

fn is_double_dot(s: &str) -> bool {
    matches!(s, "..")
        || s.eq_ignore_ascii_case(".%2e")
        || s.eq_ignore_ascii_case("%2e.")
        || s.eq_ignore_ascii_case("%2e%2e")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    SchemeStart,
    Scheme,
    NoScheme,
    SpecialRelativeOrAuthority,
    PathOrAuthority,
    Relative,
    RelativeSlash,
    SpecialAuthoritySlashes,
    SpecialAuthorityIgnoreSlashes,
    Authority,
    Host,
    Port,
    File,
    FileSlash,
    FileHost,
    PathStart,
    Path,
    OpaquePath,
    Query,
    Fragment,
}

fn err(kind: ParseErrorKind) -> ParseError {
    ParseError { kind }
}

/// Run the basic URL parser on `input` with an optional `base`.
pub(crate) fn parse(input: &str, base: Option<&Record>) -> Result<Record, ParseError> {
    let trimmed = input.trim_matches(|c: char| c <= ' ');
    // One allocation each: a URL has at most as many code points as bytes.
    let mut input: Vec<char> = Vec::with_capacity(trimmed.len());
    input.extend(
        trimmed
            .chars()
            .filter(|&c| !matches!(c, '\t' | '\n' | '\r')),
    );
    let len = input.len() as isize;
    // Code point at `p`, or `None` for EOF.
    let at = |p: isize| -> Option<char> {
        if p >= 0 && p < len {
            Some(input[p as usize])
        } else {
            None
        }
    };
    // The code points after `p`.
    let remaining = |p: isize| -> &[char] {
        let start = (p + 1).clamp(0, len) as usize;
        &input[start..]
    };

    let mut url = Record::new();
    let mut state = State::SchemeStart;
    let mut buffer = String::with_capacity(trimmed.len());
    let mut at_sign_seen = false;
    let mut inside_brackets = false;
    let mut password_token_seen = false;
    let mut pointer: isize = 0;

    loop {
        let c = at(pointer);
        match state {
            State::SchemeStart => {
                if let Some(ch) = c.filter(char::is_ascii_alphabetic) {
                    buffer.push(ch.to_ascii_lowercase());
                    state = State::Scheme;
                } else {
                    state = State::NoScheme;
                    pointer -= 1;
                }
            }
            State::Scheme => match c {
                Some(ch) if ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.') => {
                    buffer.push(ch.to_ascii_lowercase());
                }
                Some(':') => {
                    // A copy of the right size; the buffer keeps its capacity.
                    url.scheme = buffer.clone();
                    buffer.clear();
                    if url.scheme == "file" {
                        state = State::File;
                    } else if url.is_special() && base.is_some_and(|b| b.scheme == url.scheme) {
                        state = State::SpecialRelativeOrAuthority;
                    } else if url.is_special() {
                        state = State::SpecialAuthoritySlashes;
                    } else if remaining(pointer).first() == Some(&'/') {
                        state = State::PathOrAuthority;
                        pointer += 1;
                    } else {
                        url.path = Path::Opaque(String::new());
                        state = State::OpaquePath;
                    }
                }
                _ => {
                    buffer.clear();
                    state = State::NoScheme;
                    pointer = -1;
                }
            },
            State::NoScheme => {
                let Some(b) = base else {
                    return Err(err(ParseErrorKind::MissingSchemeNonRelativeUrl));
                };
                if b.has_opaque_path() && c != Some('#') {
                    return Err(err(ParseErrorKind::MissingSchemeNonRelativeUrl));
                } else if b.has_opaque_path() {
                    url.scheme.clone_from(&b.scheme);
                    url.path = b.path.clone();
                    url.query.clone_from(&b.query);
                    url.fragment = Some(String::new());
                    state = State::Fragment;
                } else if b.scheme != "file" {
                    state = State::Relative;
                    pointer -= 1;
                } else {
                    state = State::File;
                    pointer -= 1;
                }
            }
            State::SpecialRelativeOrAuthority => {
                if c == Some('/') && remaining(pointer).first() == Some(&'/') {
                    state = State::SpecialAuthorityIgnoreSlashes;
                    pointer += 1;
                } else {
                    state = State::Relative;
                    pointer -= 1;
                }
            }
            State::PathOrAuthority => {
                if c == Some('/') {
                    state = State::Authority;
                } else {
                    state = State::Path;
                    pointer -= 1;
                }
            }
            State::Relative => {
                let Some(b) = base else {
                    return Err(err(ParseErrorKind::Other));
                };
                url.scheme.clone_from(&b.scheme);
                if c == Some('/') || (url.is_special() && c == Some('\\')) {
                    state = State::RelativeSlash;
                } else {
                    url.username.clone_from(&b.username);
                    url.password.clone_from(&b.password);
                    url.host.clone_from(&b.host);
                    url.port = b.port;
                    url.path = b.path.clone();
                    url.query.clone_from(&b.query);
                    match c {
                        Some('?') => {
                            url.query = Some(String::new());
                            state = State::Query;
                        }
                        Some('#') => {
                            url.fragment = Some(String::new());
                            state = State::Fragment;
                        }
                        Some(_) => {
                            url.query = None;
                            url.shorten_path();
                            state = State::Path;
                            pointer -= 1;
                        }
                        None => {}
                    }
                }
            }
            State::RelativeSlash => {
                if url.is_special() && matches!(c, Some('/' | '\\')) {
                    state = State::SpecialAuthorityIgnoreSlashes;
                } else if c == Some('/') {
                    state = State::Authority;
                } else {
                    if let Some(b) = base {
                        url.username.clone_from(&b.username);
                        url.password.clone_from(&b.password);
                        url.host.clone_from(&b.host);
                        url.port = b.port;
                    }
                    state = State::Path;
                    pointer -= 1;
                }
            }
            State::SpecialAuthoritySlashes => {
                if c == Some('/') && remaining(pointer).first() == Some(&'/') {
                    pointer += 1;
                } else {
                    pointer -= 1;
                }
                state = State::SpecialAuthorityIgnoreSlashes;
            }
            State::SpecialAuthorityIgnoreSlashes => {
                if !matches!(c, Some('/' | '\\')) {
                    state = State::Authority;
                    pointer -= 1;
                }
            }
            State::Authority => {
                if c == Some('@') {
                    if at_sign_seen {
                        buffer.insert_str(0, "%40");
                    }
                    at_sign_seen = true;
                    for ch in buffer.chars() {
                        if ch == ':' && !password_token_seen {
                            password_token_seen = true;
                            continue;
                        }
                        let target = if password_token_seen {
                            &mut url.password
                        } else {
                            &mut url.username
                        };
                        encode_char(ch, pe::userinfo, target);
                    }
                    buffer.clear();
                } else if matches!(c, None | Some('/' | '?' | '#'))
                    || (url.is_special() && c == Some('\\'))
                {
                    if at_sign_seen && buffer.is_empty() {
                        return Err(err(ParseErrorKind::EmptyHost));
                    }
                    pointer -= buffer.chars().count() as isize + 1;
                    buffer.clear();
                    state = State::Host;
                } else if let Some(ch) = c {
                    buffer.push(ch);
                }
            }
            State::Host => {
                if c == Some(':') && !inside_brackets {
                    if buffer.is_empty() {
                        return Err(err(ParseErrorKind::EmptyHost));
                    }
                    url.host = Some(parse_host(&buffer, !url.is_special()).map_err(err)?);
                    buffer.clear();
                    state = State::Port;
                } else if matches!(c, None | Some('/' | '?' | '#'))
                    || (url.is_special() && c == Some('\\'))
                {
                    pointer -= 1;
                    if url.is_special() && buffer.is_empty() {
                        return Err(err(ParseErrorKind::EmptyHost));
                    }
                    url.host = Some(parse_host(&buffer, !url.is_special()).map_err(err)?);
                    buffer.clear();
                    state = State::PathStart;
                } else if let Some(ch) = c {
                    if ch == '[' {
                        inside_brackets = true;
                    }
                    if ch == ']' {
                        inside_brackets = false;
                    }
                    buffer.push(ch);
                }
            }
            State::Port => {
                if let Some(ch) = c.filter(char::is_ascii_digit) {
                    buffer.push(ch);
                } else if matches!(c, None | Some('/' | '?' | '#'))
                    || (url.is_special() && c == Some('\\'))
                {
                    if !buffer.is_empty() {
                        let mut port: u32 = 0;
                        for d in buffer.bytes() {
                            port = port.saturating_mul(10).saturating_add(u32::from(d - b'0'));
                        }
                        let port =
                            u16::try_from(port).map_err(|_| err(ParseErrorKind::InvalidPort))?;
                        url.port = if default_port(&url.scheme) == Some(port) {
                            None
                        } else {
                            Some(port)
                        };
                        buffer.clear();
                    }
                    state = State::PathStart;
                    pointer -= 1;
                } else {
                    return Err(err(ParseErrorKind::InvalidPort));
                }
            }
            State::File => {
                url.scheme = "file".to_owned();
                url.host = Some(Host::Empty);
                if matches!(c, Some('/' | '\\')) {
                    state = State::FileSlash;
                } else if let Some(b) = base.filter(|b| b.scheme == "file") {
                    url.host.clone_from(&b.host);
                    url.path = b.path.clone();
                    url.query.clone_from(&b.query);
                    match c {
                        Some('?') => {
                            url.query = Some(String::new());
                            state = State::Query;
                        }
                        Some('#') => {
                            url.fragment = Some(String::new());
                            state = State::Fragment;
                        }
                        Some(_) => {
                            url.query = None;
                            let rest = &input[pointer as usize..];
                            if !starts_with_windows_drive_letter(rest) {
                                url.shorten_path();
                            } else {
                                url.path = Path::List(Vec::new());
                            }
                            state = State::Path;
                            pointer -= 1;
                        }
                        None => {}
                    }
                } else {
                    state = State::Path;
                    pointer -= 1;
                }
            }
            State::FileSlash => {
                if matches!(c, Some('/' | '\\')) {
                    state = State::FileHost;
                } else {
                    if let Some(b) = base.filter(|b| b.scheme == "file") {
                        url.host.clone_from(&b.host);
                        let rest = &input[(pointer.clamp(0, len)) as usize..];
                        if !starts_with_windows_drive_letter(rest) {
                            if let Path::List(base_segments) = &b.path {
                                if let Some(first) = base_segments.first() {
                                    if is_normalized_windows_drive_letter(first) {
                                        let first = first.clone();
                                        url.segments().push(first);
                                    }
                                }
                            }
                        }
                    }
                    state = State::Path;
                    pointer -= 1;
                }
            }
            State::FileHost => {
                if matches!(c, None | Some('/' | '\\' | '?' | '#')) {
                    pointer -= 1;
                    if is_windows_drive_letter(&buffer) {
                        // The buffer is intentionally kept: it becomes the
                        // first path segment.
                        state = State::Path;
                    } else if buffer.is_empty() {
                        url.host = Some(Host::Empty);
                        state = State::PathStart;
                    } else {
                        let mut host = parse_host(&buffer, !url.is_special()).map_err(err)?;
                        if host == Host::Domain("localhost".to_owned()) {
                            host = Host::Empty;
                        }
                        url.host = Some(host);
                        buffer.clear();
                        state = State::PathStart;
                    }
                } else if let Some(ch) = c {
                    buffer.push(ch);
                }
            }
            State::PathStart => {
                if url.is_special() {
                    state = State::Path;
                    if !matches!(c, Some('/' | '\\')) {
                        pointer -= 1;
                    }
                } else if c == Some('?') {
                    url.query = Some(String::new());
                    state = State::Query;
                } else if c == Some('#') {
                    url.fragment = Some(String::new());
                    state = State::Fragment;
                } else if c.is_some() {
                    state = State::Path;
                    if c != Some('/') {
                        pointer -= 1;
                    }
                }
            }
            State::Path => {
                let special = url.is_special();
                let is_slash = c == Some('/') || (special && c == Some('\\'));
                if c.is_none() || is_slash || matches!(c, Some('?' | '#')) {
                    if is_double_dot(&buffer) {
                        url.shorten_path();
                        if !is_slash {
                            url.segments().push(String::new());
                        }
                    } else if is_single_dot(&buffer) {
                        if !is_slash {
                            url.segments().push(String::new());
                        }
                    } else {
                        let is_file = url.scheme == "file";
                        let segments = url.segments();
                        if is_file && segments.is_empty() && is_windows_drive_letter(&buffer) {
                            buffer.replace_range(1..2, ":");
                        }
                        segments.push(std::mem::take(&mut buffer));
                    }
                    buffer.clear();
                    if c == Some('?') {
                        url.query = Some(String::new());
                        state = State::Query;
                    } else if c == Some('#') {
                        url.fragment = Some(String::new());
                        state = State::Fragment;
                    }
                } else if let Some(ch) = c {
                    encode_char(ch, pe::path, &mut buffer);
                }
            }
            State::OpaquePath => match c {
                Some('?') => {
                    url.query = Some(String::new());
                    state = State::Query;
                }
                Some('#') => {
                    url.fragment = Some(String::new());
                    state = State::Fragment;
                }
                Some(' ') => {
                    let next = remaining(pointer).first();
                    let path = url.opaque_path();
                    if matches!(next, Some('?' | '#')) {
                        path.push_str("%20");
                    } else {
                        path.push(' ');
                    }
                }
                Some(ch) => encode_char(ch, pe::c0_control, url.opaque_path()),
                None => {}
            },
            State::Query => {
                if matches!(c, None | Some('#')) {
                    let set: pe::EncodeSet = if url.is_special() {
                        pe::special_query
                    } else {
                        pe::query
                    };
                    let query = url.query.get_or_insert_with(String::new);
                    encode_str(&buffer, set, query);
                    buffer.clear();
                    if c == Some('#') {
                        url.fragment = Some(String::new());
                        state = State::Fragment;
                    }
                } else if let Some(ch) = c {
                    buffer.push(ch);
                }
            }
            State::Fragment => {
                if let Some(ch) = c {
                    encode_char(
                        ch,
                        pe::fragment,
                        url.fragment.get_or_insert_with(String::new),
                    );
                }
            }
        }
        if pointer >= len {
            break;
        }
        pointer += 1;
    }
    Ok(url)
}
