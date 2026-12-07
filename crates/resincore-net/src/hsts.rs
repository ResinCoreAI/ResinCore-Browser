//! HTTP Strict Transport Security (RFC 6797) and the HTTPS upgrade of URLs (phase-3 design
//! §11.4).
//!
//! Only dynamic entries learned from `Strict-Transport-Security` headers: there is no
//! preload list in phase 3 (design §23 item 6). A header counts only when it arrived over
//! HTTPS whose certificate verified; the caller says so with `secure`. IP-literal hosts are
//! never noted (RFC 6797 §8.1). `max-age` is capped at one year, as other browsers do.

use std::collections::HashMap;

use resincore_url::{Host, Url};

/// Longest `max-age` kept (seconds): 365 days.
pub const MAX_AGE_CAP: u64 = 365 * 24 * 60 * 60;
/// Most HSTS hosts kept; past this the entry that expires first is dropped.
pub const MAX_ENTRIES: usize = 10_000;
/// Longest header value parsed (bytes); longer values are ignored.
pub const MAX_HEADER_LEN: usize = 4096;

/// A parsed `Strict-Transport-Security` header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HstsHeader {
    /// `max-age` in seconds (not yet capped).
    pub max_age: u64,
    /// Whether `includeSubDomains` was present.
    pub include_subdomains: bool,
}

/// Parse one `Strict-Transport-Security` value (RFC 6797 §6.1).
///
/// Returns `None` for a value the UA must ignore: no `max-age`, a directive repeated, a
/// malformed directive or value, an `includeSubDomains` with a value, or an over-long value.
/// Unknown directives are ignored. A `max-age` too large for `u64` saturates.
pub fn parse_header(value: &str) -> Option<HstsHeader> {
    if value.len() > MAX_HEADER_LEN {
        return None;
    }
    let mut max_age = None;
    let mut include_subdomains = false;
    let mut seen: Vec<String> = Vec::new();
    for directive in split_directives(value)? {
        let directive = directive.trim_matches(is_ows);
        if directive.is_empty() {
            continue;
        }
        let (name, val) = match directive.split_once('=') {
            Some((n, v)) => (n.trim_matches(is_ows), Some(v.trim_matches(is_ows))),
            None => (directive, None),
        };
        if name.is_empty() || !name.bytes().all(crate::http1::is_tchar) {
            return None;
        }
        let lower = name.to_ascii_lowercase();
        if seen.contains(&lower) {
            return None; // RFC 6797 §6.1 rule 2: every directive at most once
        }
        if seen.len() >= 32 {
            return None;
        }
        seen.push(lower.clone());
        let val = match val {
            Some(v) => Some(unquote(v)?),
            None => None,
        };
        match lower.as_str() {
            "max-age" => {
                let v = val?;
                if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                let n = v.bytes().fold(0u64, |acc, b| {
                    acc.saturating_mul(10).saturating_add(u64::from(b - b'0'))
                });
                max_age = Some(n);
            }
            "includesubdomains" => {
                if val.is_some() {
                    return None;
                }
                include_subdomains = true;
            }
            _ => {} // unknown directives are ignored
        }
    }
    Some(HstsHeader {
        max_age: max_age?,
        include_subdomains,
    })
}

fn is_ows(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// Split on `;` outside quoted strings. `None` if a quote is left open.
fn split_directives(value: &str) -> Option<Vec<&str>> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut in_quotes = false;
    let mut escaped = false;
    for (i, b) in value.bytes().enumerate() {
        if in_quotes {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_quotes = false;
            }
        } else if b == b'"' {
            in_quotes = true;
        } else if b == b';' {
            out.push(value.get(start..i)?);
            start = i + 1;
        }
    }
    if in_quotes {
        return None;
    }
    out.push(value.get(start..)?);
    Some(out)
}

/// A token, or the content of a quoted-string. `None` if it is neither.
fn unquote(v: &str) -> Option<String> {
    if let Some(inner) = v.strip_prefix('"') {
        let inner = inner.strip_suffix('"')?;
        let mut out = String::new();
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => out.push(chars.next()?),
                '"' => return None,
                c => out.push(c),
            }
        }
        Some(out)
    } else if v.bytes().all(crate::http1::is_tchar) {
        Some(v.to_owned())
    } else {
        None
    }
}

/// One known HSTS host, as stored through [`crate::NetStore`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HstsEntry {
    /// The host (ASCII domain, lower case, no trailing dot).
    pub host: String,
    /// Whether subdomains are covered too.
    pub include_subdomains: bool,
    /// When the entry was learned or last refreshed (Unix seconds).
    pub created: u64,
    /// When it stops applying (Unix seconds). An entry with `expires <= created` records a
    /// removal (`max-age=0` or cleared data): the store deletes the host.
    pub expires: u64,
}

impl HstsEntry {
    /// Whether this entry records a removal.
    pub fn is_removal(&self) -> bool {
        self.expires <= self.created
    }
}

/// The set of known HSTS hosts.
#[derive(Debug, Default)]
pub struct HstsStore {
    entries: HashMap<String, HstsEntry>,
}

/// The host name an HSTS entry may be keyed by: domains only, without a trailing dot.
fn hsts_host(host: &Host) -> Option<&str> {
    match host {
        Host::Domain(d) => {
            let d = d.strip_suffix('.').unwrap_or(d);
            (!d.is_empty()).then_some(d)
        }
        _ => None,
    }
}

impl HstsStore {
    /// An empty store.
    pub fn new() -> HstsStore {
        HstsStore::default()
    }

    /// A store holding `entries` (as loaded from [`crate::NetStore`]); expired entries and
    /// removals are skipped.
    pub fn from_entries(entries: Vec<HstsEntry>, now: u64) -> HstsStore {
        let mut store = HstsStore::new();
        for e in entries {
            if !e.is_removal() && e.expires > now && !e.host.is_empty() {
                store.insert(e);
            }
        }
        store
    }

    fn insert(&mut self, entry: HstsEntry) {
        if self.entries.len() >= MAX_ENTRIES && !self.entries.contains_key(&entry.host) {
            let first = self
                .entries
                .values()
                .min_by_key(|e| e.expires)
                .map(|e| e.host.clone());
            if let Some(h) = first {
                self.entries.remove(&h);
            }
        }
        self.entries.insert(entry.host.clone(), entry);
    }

    /// Number of entries (including expired ones not yet dropped).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the store is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Process the `Strict-Transport-Security` value received from `host`. `secure` must be
    /// true only for HTTPS with a verified certificate and no errors; otherwise the header is
    /// ignored (RFC 6797 §8.1). Returns the change to persist, if any.
    pub fn process_header(
        &mut self,
        host: &Host,
        value: &str,
        secure: bool,
        now: u64,
    ) -> Option<HstsEntry> {
        if !secure {
            return None;
        }
        let name = hsts_host(host)?;
        let header = parse_header(value)?;
        if header.max_age == 0 {
            let removed = self.entries.remove(name)?;
            return Some(HstsEntry {
                expires: now,
                created: now,
                ..removed
            });
        }
        let entry = HstsEntry {
            host: name.to_owned(),
            include_subdomains: header.include_subdomains,
            created: now,
            expires: now.saturating_add(header.max_age.min(MAX_AGE_CAP)),
        };
        self.insert(entry.clone());
        Some(entry)
    }

    /// Whether requests to `host` must use HTTPS at `now` (RFC 6797 §8.2: a congruent match,
    /// or a superdomain match with `includeSubDomains`).
    pub fn is_hsts_host(&self, host: &Host, now: u64) -> bool {
        let Some(name) = hsts_host(host) else {
            return false;
        };
        let live = |e: &&HstsEntry| e.expires > now;
        if self.entries.get(name).filter(live).is_some() {
            return true;
        }
        let mut rest = name;
        while let Some((_, parent)) = rest.split_once('.') {
            if let Some(e) = self.entries.get(parent).filter(live) {
                if e.include_subdomains {
                    return true;
                }
            }
            rest = parent;
        }
        false
    }

    /// Remove entries learned at or after `since` (0 = all). Returns the removals to persist.
    pub fn clear_since(&mut self, since: u64, now: u64) -> Vec<HstsEntry> {
        let hosts: Vec<String> = self
            .entries
            .values()
            .filter(|e| e.created >= since)
            .map(|e| e.host.clone())
            .collect();
        hosts
            .into_iter()
            .filter_map(|h| self.entries.remove(&h))
            .map(|e| HstsEntry {
                created: now,
                expires: now,
                ..e
            })
            .collect()
    }
}

/// `url` with `https` in place of `http` (RFC 6797 §8.3: an explicit port 80 becomes the
/// default port, other ports are kept). Other URLs are returned unchanged.
pub fn upgrade_to_https(url: &Url) -> Url {
    if url.scheme() != "http" {
        return url.clone();
    }
    let rest = url.as_str().get(4..).unwrap_or("");
    // `http://h:80/` never serializes with `:80`, so only the scheme changes.
    Url::parse(&format!("https{rest}")).unwrap_or_else(|_| url.clone())
}

/// Fuzz body of `hsts_header`: arbitrary values never panic, and a value that parses has
/// the effect it describes on the store.
#[doc(hidden)]
pub fn fuzz_hsts_header(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let now = 1_700_000_000u64;
    let parsed = parse_header(&text);
    let Some(host) = Url::parse("https://example.com/")
        .ok()
        .and_then(|u| u.host().cloned())
    else {
        return;
    };
    let Some(sub) = Url::parse("https://a.example.com/")
        .ok()
        .and_then(|u| u.host().cloned())
    else {
        return;
    };
    let mut store = HstsStore::new();
    let change = store.process_header(&host, &text, true, now);
    match parsed {
        None => {
            assert!(change.is_none());
            assert!(store.is_empty());
        }
        Some(h) if h.max_age == 0 => assert!(!store.is_hsts_host(&host, now)),
        Some(h) => {
            let entry = change.unwrap_or_else(|| HstsEntry {
                host: String::new(),
                include_subdomains: false,
                created: 0,
                expires: 0,
            });
            assert!(entry.expires <= now + MAX_AGE_CAP);
            assert!(store.is_hsts_host(&host, now));
            assert_eq!(store.is_hsts_host(&sub, now), h.include_subdomains);
        }
    }
    // Never noted from an insecure response.
    let mut insecure = HstsStore::new();
    assert!(insecure.process_header(&host, &text, false, now).is_none());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(s: &str) -> Host {
        Url::parse(&format!("https://{s}/"))
            .ok()
            .and_then(|u| u.host().cloned())
            .unwrap_or(Host::Empty)
    }

    #[test]
    fn parses_rfc_6797_examples() {
        // RFC 6797 §6.2 examples.
        assert_eq!(
            parse_header("max-age=31536000"),
            Some(HstsHeader {
                max_age: 31_536_000,
                include_subdomains: false
            })
        );
        assert_eq!(
            parse_header("max-age=15768000 ; includeSubDomains"),
            Some(HstsHeader {
                max_age: 15_768_000,
                include_subdomains: true
            })
        );
        assert_eq!(
            parse_header("max-age=\"31536000\"").map(|h| h.max_age),
            Some(31_536_000)
        );
        assert_eq!(parse_header("max-age=0").map(|h| h.max_age), Some(0));
        assert_eq!(
            parse_header("INCLUDESUBDOMAINS; MAX-AGE=5; unknown=\"x;y\"; ;"),
            Some(HstsHeader {
                max_age: 5,
                include_subdomains: true
            })
        );
    }

    #[test]
    fn rejects_invalid_headers() {
        for bad in [
            "",
            "includeSubDomains",
            "max-age",
            "max-age=",
            "max-age=-1",
            "max-age=1.5",
            "max-age=1; max-age=2",
            "max-age=1; includeSubDomains; includesubdomains",
            "max-age=1; includeSubDomains=yes",
            "max-age=\"1",
            "max age=1",
            "max-age=1 2",
        ] {
            assert_eq!(parse_header(bad), None, "{bad}");
        }
        assert_eq!(parse_header(&"x".repeat(MAX_HEADER_LEN + 1)), None);
        assert_eq!(
            parse_header("max-age=99999999999999999999999").map(|h| h.max_age),
            Some(u64::MAX)
        );
    }

    #[test]
    fn store_matching_and_expiry() {
        let mut s = HstsStore::new();
        let now = 1_000;
        assert!(
            s.process_header(
                &host("example.com"),
                "max-age=100; includeSubDomains",
                true,
                now
            )
            .is_some()
        );
        assert!(
            s.process_header(&host("plain.test"), "max-age=100", true, now)
                .is_some()
        );
        assert!(s.is_hsts_host(&host("example.com"), now));
        assert!(s.is_hsts_host(&host("a.b.example.com"), now));
        assert!(!s.is_hsts_host(&host("notexample.com"), now));
        assert!(s.is_hsts_host(&host("plain.test"), now));
        assert!(!s.is_hsts_host(&host("sub.plain.test"), now));
        // Expired at now + 100.
        assert!(!s.is_hsts_host(&host("example.com"), now + 100));
        // max-age=0 removes.
        let removal = s
            .process_header(&host("example.com"), "max-age=0", true, now + 1)
            .unwrap();
        assert!(removal.is_removal());
        assert!(!s.is_hsts_host(&host("example.com"), now + 1));
    }

    #[test]
    fn insecure_and_ip_hosts_are_ignored() {
        let mut s = HstsStore::new();
        assert!(
            s.process_header(&host("a.test"), "max-age=100", false, 0)
                .is_none()
        );
        assert!(
            s.process_header(&host("127.0.0.1"), "max-age=100", true, 0)
                .is_none()
        );
        assert!(
            s.process_header(&host("[::1]"), "max-age=100", true, 0)
                .is_none()
        );
        assert!(s.is_empty());
    }

    #[test]
    fn max_age_is_capped_and_clear_since() {
        let mut s = HstsStore::new();
        let e = s
            .process_header(&host("a.test"), "max-age=999999999999", true, 10)
            .unwrap();
        assert_eq!(e.expires, 10 + MAX_AGE_CAP);
        s.process_header(&host("b.test"), "max-age=50", true, 20);
        let removed = s.clear_since(15, 30);
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].host, "b.test");
        assert!(removed[0].is_removal());
        assert!(s.is_hsts_host(&host("a.test"), 30));
        let reloaded = HstsStore::from_entries(vec![e, removed[0].clone()], 30);
        assert_eq!(reloaded.len(), 1);
    }

    #[test]
    fn upgrade_keeps_port_and_path() {
        let up = |s: &str| {
            upgrade_to_https(&Url::parse(s).unwrap())
                .as_str()
                .to_owned()
        };
        assert_eq!(up("http://a.test/x?y#z"), "https://a.test/x?y#z");
        assert_eq!(up("http://a.test:80/"), "https://a.test/");
        assert_eq!(up("http://a.test:8080/"), "https://a.test:8080/");
        assert_eq!(up("http://a.test:443/"), "https://a.test/");
        assert_eq!(up("https://a.test/"), "https://a.test/");
    }
}
