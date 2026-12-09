//! Content Security Policy Level 2 (phase-4 design §14.3, M4.4): parsing the
//! `Content-Security-Policy` header and the checks the browser (URLs of subresources and
//! `fetch()`) and the renderer (inline script, event handler attributes, `eval`) make.
//!
//! Every policy of a [`PolicySet`] is enforced: a load is allowed only if all allow it.
//! `Content-Security-Policy-Report-Only`, reporting (`report-uri`), `<meta http-equiv>`,
//! `sandbox`, `strict-dynamic` and hash sources other than SHA-256 are not supported: an
//! unknown hash algorithm matches nothing.

use crate::Url;

/// Most policies kept for one document.
pub const MAX_POLICIES: usize = 16;
/// Most directives kept per policy.
pub const MAX_DIRECTIVES: usize = 64;
/// Most sources kept per directive.
pub const MAX_SOURCES: usize = 256;
/// Longest header text parsed (bytes); the rest is ignored.
pub const MAX_HEADER_BYTES: usize = 64 << 10;

/// The directives this implementation enforces.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Directive {
    /// `default-src`: the fallback of the fetch directives.
    DefaultSrc,
    /// `script-src`.
    ScriptSrc,
    /// `style-src`.
    StyleSrc,
    /// `img-src`.
    ImgSrc,
    /// `font-src`.
    FontSrc,
    /// `connect-src` (`fetch()`, `XMLHttpRequest`, `WebSocket`).
    ConnectSrc,
    /// `media-src`.
    MediaSrc,
    /// `object-src`.
    ObjectSrc,
    /// `frame-src` (falls back to `child-src`).
    FrameSrc,
    /// `child-src`.
    ChildSrc,
    /// `form-action` (no fallback).
    FormAction,
    /// `base-uri` (no fallback).
    BaseUri,
}

impl Directive {
    fn from_name(name: &str) -> Option<Directive> {
        Some(match name {
            "default-src" => Directive::DefaultSrc,
            "script-src" => Directive::ScriptSrc,
            "style-src" => Directive::StyleSrc,
            "img-src" => Directive::ImgSrc,
            "font-src" => Directive::FontSrc,
            "connect-src" => Directive::ConnectSrc,
            "media-src" => Directive::MediaSrc,
            "object-src" => Directive::ObjectSrc,
            "frame-src" => Directive::FrameSrc,
            "child-src" => Directive::ChildSrc,
            "form-action" => Directive::FormAction,
            "base-uri" => Directive::BaseUri,
            _ => return None,
        })
    }

    /// The directives consulted for this one, most specific first.
    fn chain(self) -> &'static [Directive] {
        match self {
            Directive::FrameSrc => &[
                Directive::FrameSrc,
                Directive::ChildSrc,
                Directive::DefaultSrc,
            ],
            Directive::FormAction => &[Directive::FormAction],
            Directive::BaseUri => &[Directive::BaseUri],
            Directive::DefaultSrc => &[Directive::DefaultSrc],
            Directive::ScriptSrc => &[Directive::ScriptSrc, Directive::DefaultSrc],
            Directive::StyleSrc => &[Directive::StyleSrc, Directive::DefaultSrc],
            Directive::ImgSrc => &[Directive::ImgSrc, Directive::DefaultSrc],
            Directive::FontSrc => &[Directive::FontSrc, Directive::DefaultSrc],
            Directive::ConnectSrc => &[Directive::ConnectSrc, Directive::DefaultSrc],
            Directive::MediaSrc => &[Directive::MediaSrc, Directive::DefaultSrc],
            Directive::ObjectSrc => &[Directive::ObjectSrc, Directive::DefaultSrc],
            Directive::ChildSrc => &[Directive::ChildSrc, Directive::DefaultSrc],
        }
    }
}

/// One source expression (CSP2 §4.2).
#[derive(Clone, PartialEq, Eq, Debug)]
enum Source {
    /// `*`.
    Any,
    /// `'self'`.
    SelfOrigin,
    /// `'unsafe-inline'`.
    UnsafeInline,
    /// `'unsafe-eval'`.
    UnsafeEval,
    /// `'nonce-…'`.
    Nonce(String),
    /// `'sha256-…'` (standard base64, normalised); other algorithms are `Unsupported`.
    Sha256(String),
    /// `scheme:`.
    Scheme(String),
    /// `[scheme://]host[:port][/path]`.
    Host {
        scheme: Option<String>,
        /// Lower case; a leading `*.` matches any subdomain.
        host: String,
        /// `None`: the scheme's default port; `Some(None)`: `*`.
        port: Option<Option<u16>>,
        path: Option<String>,
    },
    /// Something this implementation does not know (matches nothing).
    Unsupported,
}

/// The source list of one directive. `'none'` and an empty list both match nothing.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
struct SourceList(Vec<Source>);

/// One policy (one comma-separated part of a header).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Policy {
    directives: Vec<(Directive, SourceList)>,
}

/// Every policy that applies to a document.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct PolicySet {
    policies: Vec<Policy>,
}

impl PolicySet {
    /// Parse the values of every `Content-Security-Policy` header of a response.
    pub fn parse<'a>(headers: impl IntoIterator<Item = &'a str>) -> PolicySet {
        let mut set = PolicySet::default();
        let mut budget = MAX_HEADER_BYTES;
        for value in headers {
            let value = value.get(..value.len().min(budget)).unwrap_or("");
            budget = budget.saturating_sub(value.len());
            for part in value.split(',') {
                if set.policies.len() >= MAX_POLICIES {
                    return set;
                }
                let p = Policy::parse(part);
                if !p.directives.is_empty() {
                    set.policies.push(p);
                }
            }
        }
        set
    }

    /// No policy applies.
    pub fn is_empty(&self) -> bool {
        self.policies.is_empty()
    }

    /// Whether a load of `url` governed by `directive` is allowed for a document of origin
    /// `self_url`. `redirected`: the URL is the result of a redirect (paths are not compared,
    /// CSP2 §4.2.2.3).
    pub fn allows_url(
        &self,
        directive: Directive,
        url: &Url,
        self_url: &Url,
        redirected: bool,
    ) -> bool {
        self.policies.iter().all(|p| match p.list(directive) {
            None => true,
            Some(l) => {
                l.0.iter()
                    .any(|s| matches_url(s, url, self_url, redirected))
            }
        })
    }

    /// Whether an inline `<script>` with `nonce` (the element's `nonce` attribute) and text
    /// `text` may run (CSP2 §4.2.2.1, §7.15).
    pub fn allows_inline_script(&self, nonce: Option<&str>, text: &str) -> bool {
        let mut hash = None;
        self.policies
            .iter()
            .all(|p| match p.list(Directive::ScriptSrc) {
                None => true,
                Some(l) => l.allows_inline(nonce, || {
                    hash.get_or_insert_with(|| base64(&sha256(text.as_bytes())))
                        .clone()
                }),
            })
    }

    /// Whether an inline event handler attribute or a `javascript:` URL may run: only with
    /// `'unsafe-inline'` (and no nonce or hash in the list).
    pub fn allows_inline_handler(&self) -> bool {
        self.policies
            .iter()
            .all(|p| match p.list(Directive::ScriptSrc) {
                None => true,
                Some(l) => l.allows_inline(None, String::new),
            })
    }

    /// Whether `eval` and the `Function` constructors may compile strings.
    pub fn allows_eval(&self) -> bool {
        self.policies
            .iter()
            .all(|p| match p.list(Directive::ScriptSrc) {
                None => true,
                Some(l) => l.0.contains(&Source::UnsafeEval),
            })
    }
}

impl Policy {
    /// Parse one serialized policy (CSP2 §4.1). The first occurrence of a directive wins;
    /// unknown directives are ignored.
    pub fn parse(text: &str) -> Policy {
        let mut p = Policy::default();
        for token in text.split(';') {
            if p.directives.len() >= MAX_DIRECTIVES {
                break;
            }
            let mut words = token.split_ascii_whitespace();
            let Some(name) = words.next() else {
                continue;
            };
            let Some(d) = Directive::from_name(&name.to_ascii_lowercase()) else {
                continue;
            };
            if p.directives.iter().any(|(e, _)| *e == d) {
                continue;
            }
            let list = SourceList(words.take(MAX_SOURCES).filter_map(parse_source).collect());
            p.directives.push((d, list));
        }
        p
    }

    /// The source list that governs `directive` (after fallback); `None` if nothing does.
    fn list(&self, directive: Directive) -> Option<&SourceList> {
        directive
            .chain()
            .iter()
            .find_map(|d| self.directives.iter().find(|(e, _)| e == d).map(|(_, l)| l))
    }
}

impl SourceList {
    fn allows_inline(&self, nonce: Option<&str>, hash: impl FnOnce() -> String) -> bool {
        let has_nonce_or_hash = self
            .0
            .iter()
            .any(|s| matches!(s, Source::Nonce(_) | Source::Sha256(_)));
        if let Some(n) = nonce.filter(|n| !n.is_empty()) {
            if self
                .0
                .iter()
                .any(|s| matches!(s, Source::Nonce(v) if v == n))
            {
                return true;
            }
        }
        if self.0.iter().any(|s| matches!(s, Source::Sha256(_))) {
            let h = hash();
            if !h.is_empty()
                && self
                    .0
                    .iter()
                    .any(|s| matches!(s, Source::Sha256(v) if *v == h))
            {
                return true;
            }
        }
        // A nonce or hash in the list turns `'unsafe-inline'` off (CSP2 §4.2.2.1 note).
        !has_nonce_or_hash && self.0.contains(&Source::UnsafeInline)
    }
}

fn parse_source(word: &str) -> Option<Source> {
    let lower = word.to_ascii_lowercase();
    Some(match lower.as_str() {
        "'none'" => return None,
        "*" => Source::Any,
        "'self'" => Source::SelfOrigin,
        "'unsafe-inline'" => Source::UnsafeInline,
        "'unsafe-eval'" => Source::UnsafeEval,
        _ if lower.starts_with("'nonce-") && lower.ends_with('\'') && word.len() > 8 => {
            Source::Nonce(word.get(7..word.len() - 1)?.to_owned())
        }
        _ if lower.starts_with("'sha256-") && lower.ends_with('\'') && word.len() > 9 => {
            Source::Sha256(normalize_base64(word.get(8..word.len() - 1)?))
        }
        _ if lower.starts_with('\'') => Source::Unsupported,
        _ => host_source(&lower).unwrap_or(Source::Unsupported),
    })
}

/// `base64url` to `base64`, with padding.
fn normalize_base64(v: &str) -> String {
    let mut s: String = v
        .chars()
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            c => c,
        })
        .filter(|c| *c != '=')
        .collect();
    while s.len() % 4 != 0 {
        s.push('=');
    }
    s
}

fn host_source(word: &str) -> Option<Source> {
    let ok_scheme = |s: &str| {
        s.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    };
    // `scheme:` alone.
    if let Some(s) = word.strip_suffix(':') {
        if ok_scheme(s) {
            return Some(Source::Scheme(s.to_owned()));
        }
    }
    let (scheme, rest) = match word.split_once("://") {
        Some((s, r)) if ok_scheme(s) => (Some(s.to_owned()), r),
        Some(_) => return None,
        None => (None, word),
    };
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], Some(rest[i..].to_owned())),
        None => (rest, None),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, "*")) => (h, Some(None)),
        Some((h, p)) => (h, Some(Some(p.parse::<u16>().ok()?))),
        None => (hostport, None),
    };
    let bare = host.strip_prefix("*.").unwrap_or(host);
    if host.is_empty()
        || (host != "*"
            && !bare
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.')))
    {
        return None;
    }
    if host == "*" && scheme.is_none() && port.is_none() && path.is_none() {
        return Some(Source::Any);
    }
    Some(Source::Host {
        scheme,
        host: host.to_owned(),
        port,
        path,
    })
}

/// Whether a URL with scheme `url` matches a source scheme `src` (CSP3 "scheme-part match":
/// `http` also admits `https`, `ws` also `wss`).
fn scheme_matches(src: &str, url: &str) -> bool {
    src == url || (src == "http" && url == "https") || (src == "ws" && url == "wss")
}

fn matches_url(s: &Source, url: &Url, self_url: &Url, redirected: bool) -> bool {
    match s {
        Source::Any => {
            // `*` does not admit `data:`, `blob:` and `filesystem:` (CSP2 §4.2.2).
            !matches!(url.scheme(), "data" | "blob" | "filesystem")
        }
        Source::SelfOrigin => {
            let (a, b) = (url.origin(), self_url.origin());
            a.same_origin(&b)
                || (self_url.scheme() == "http"
                    && url.scheme() == "https"
                    && url.host_str() == self_url.host_str()
                    && (url.port().is_none() || url.port() == self_url.port()))
        }
        Source::Scheme(sc) => scheme_matches(sc, url.scheme()),
        Source::Host {
            scheme,
            host,
            port,
            path,
        } => {
            let src_scheme = scheme.as_deref().unwrap_or(self_url.scheme());
            if !scheme_matches(src_scheme, url.scheme()) {
                return false;
            }
            let Some(uh) = url.host_str() else {
                return false;
            };
            let uh = uh.to_ascii_lowercase();
            let host_ok = if host == "*" {
                true
            } else if let Some(suffix) = host.strip_prefix("*.") {
                uh.len() > suffix.len() + 1
                    && uh.ends_with(suffix)
                    && uh.as_bytes()[uh.len() - suffix.len() - 1] == b'.'
            } else {
                uh == *host
            };
            if !host_ok {
                return false;
            }
            let port_ok = match port {
                Some(None) => true,
                Some(Some(p)) => url.port_or_known_default() == Some(*p),
                None => {
                    let default = default_port(src_scheme);
                    let up = url.port_or_known_default();
                    up == default
                        || (src_scheme == "http" && url.scheme() == "https" && url.port().is_none())
                }
            };
            if !port_ok {
                return false;
            }
            match path {
                Some(p) if !redirected => {
                    let up = url.path();
                    if p.ends_with('/') {
                        up.starts_with(p.as_str())
                    } else {
                        up == p
                    }
                }
                _ => true,
            }
        }
        Source::UnsafeInline
        | Source::UnsafeEval
        | Source::Nonce(_)
        | Source::Sha256(_)
        | Source::Unsupported => false,
    }
}

fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        "ftp" => Some(21),
        _ => None,
    }
}

/// SHA-256 (FIPS 180-4).
pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for block in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7]
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [
                t1.wrapping_add(t2),
                v[0],
                v[1],
                v[2],
                v[3].wrapping_add(t1),
                v[4],
                v[5],
                v[6],
            ];
        }
        for (a, b) in h.iter_mut().zip(v) {
            *a = a.wrapping_add(b);
        }
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Standard base64 with padding.
fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            if i <= c.len() {
                out.push(char::from(T[(n >> shift) as usize & 63]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).expect("url")
    }

    #[test]
    fn sha256_and_base64_known_values() {
        assert_eq!(
            base64(&sha256(b"abc")),
            "ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0="
        );
        assert_eq!(
            base64(&sha256(b"")),
            "47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU="
        );
        assert_eq!(base64(b"ab"), "YWI=");
    }

    #[test]
    fn urls_follow_the_fetch_directives() {
        let me = u("https://site.test/app/");
        let p = PolicySet::parse([
            "default-src 'self'; img-src * data:; script-src https://cdn.test/js/ *.static.test:*",
        ]);
        let ok = |d, s: &str| p.allows_url(d, &u(s), &me, false);
        assert!(ok(Directive::StyleSrc, "https://site.test/a.css"));
        assert!(!ok(Directive::StyleSrc, "https://other.test/a.css"));
        assert!(ok(Directive::ImgSrc, "https://anything.test/x.png"));
        assert!(ok(Directive::ImgSrc, "data:image/png;base64,AA"));
        assert!(ok(Directive::ScriptSrc, "https://cdn.test/js/app.js"));
        assert!(!ok(Directive::ScriptSrc, "https://cdn.test/other/app.js"));
        assert!(ok(Directive::ScriptSrc, "https://a.static.test:8443/x.js"));
        assert!(!ok(Directive::ScriptSrc, "https://static.test/x.js"));
        // `script-src` replaces `default-src`: 'self' is not in it.
        assert!(!ok(Directive::ScriptSrc, "https://site.test/x.js"));
        // After a redirect the path is not compared.
        assert!(p.allows_url(
            Directive::ScriptSrc,
            &u("https://cdn.test/elsewhere.js"),
            &me,
            true
        ));
        // `connect-src` falls back to `default-src`.
        assert!(ok(Directive::ConnectSrc, "https://site.test/api"));
        assert!(!ok(Directive::ConnectSrc, "https://api.test/"));
        // No policy allows everything; two policies must both allow.
        assert!(PolicySet::default().allows_url(
            Directive::ScriptSrc,
            &u("https://x.test/"),
            &me,
            false
        ));
        let two = PolicySet::parse(["script-src *", "script-src 'none'"]);
        assert!(!two.allows_url(Directive::ScriptSrc, &u("https://x.test/"), &me, false));
        // `form-action` and `base-uri` do not fall back.
        assert!(p.allows_url(Directive::FormAction, &u("https://x.test/"), &me, false));
    }

    #[test]
    fn inline_script_nonces_hashes_and_eval() {
        let h = base64(&sha256(b"alert(1)"));
        let p = PolicySet::parse([
            format!("script-src 'nonce-abc' 'sha256-{h}' 'unsafe-inline'").as_str(),
        ]);
        assert!(p.allows_inline_script(Some("abc"), "anything"));
        assert!(!p.allows_inline_script(Some("abd"), "anything"));
        assert!(p.allows_inline_script(None, "alert(1)"));
        assert!(!p.allows_inline_script(None, "alert(2)"));
        // The nonce turned 'unsafe-inline' off.
        assert!(!p.allows_inline_handler());
        assert!(!p.allows_eval());
        let open = PolicySet::parse(["default-src 'self' 'unsafe-inline' 'unsafe-eval'"]);
        assert!(open.allows_inline_script(None, "x"));
        assert!(open.allows_inline_handler());
        assert!(open.allows_eval());
        let styles_only = PolicySet::parse(["style-src 'self'"]);
        assert!(styles_only.allows_inline_script(None, "x") && styles_only.allows_eval());
        // base64url hashes are normalised.
        let url_hash = h.replace('+', "-").replace('/', "_").replace('=', "");
        let p2 = PolicySet::parse([format!("script-src 'sha256-{url_hash}'").as_str()]);
        assert!(p2.allows_inline_script(None, "alert(1)"));
    }
}
