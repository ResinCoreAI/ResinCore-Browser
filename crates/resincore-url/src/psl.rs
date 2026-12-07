//! Public Suffix List lookups, registrable domain and site (phase-3 design §11.1).
//!
//! The rules come from `public_suffix_list.dat` (MPL-2.0 data, pinned in
//! `xtask/data-sources.lock`), turned into a sorted static table by `cargo xtask gen psl`.
//! Both the ICANN and the private section are used, as browsers do for cookies and sites.
//! Rules with non-ASCII labels are stored as A-labels (`xn--…`), the form [`Host::Domain`]
//! holds.
//!
//! The algorithm is the one on <https://publicsuffix.org/list/>: an exception rule wins,
//! otherwise the matching rule with the most labels, otherwise the implicit rule `*`.
//! Lookups allocate nothing and look at each label suffix of the input once.

use std::fmt;
use std::net::Ipv4Addr;

use crate::{Host, Url};

#[path = "psl_table.rs"]
mod table;

/// Flag: the string is a normal rule.
const NORMAL: u8 = 1;
/// Flag: `*.` + the string is a wildcard rule.
const WILDCARD: u8 = 2;
/// Flag: `!` + the string is an exception rule.
const EXCEPTION: u8 = 4;
/// Flag: the rule comes from the private section.
#[allow(dead_code)] // part of the table format; no caller distinguishes sections yet
const PRIVATE: u8 = 8;

/// Longest domain looked up (bytes); longer inputs have no public suffix.
const MAX_DOMAIN: usize = 253;

/// Rule `i` of the table.
fn rule(i: usize) -> Option<&'static str> {
    let start = *table::STARTS.get(i)? as usize;
    // Each rule is followed by one `\n`.
    let end = (*table::STARTS.get(i + 1)? as usize).checked_sub(1)?;
    table::RULES.get(start..end)
}

/// Flags of `name` in the table (0 if it is not there).
fn flags(name: &str) -> u8 {
    let (mut lo, mut hi) = (0usize, table::RULE_COUNT);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let Some(r) = rule(mid) else { return 0 };
        match r.cmp(name) {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => return table::FLAGS.get(mid).copied().unwrap_or(0),
        }
    }
    0
}

/// Whether `host` is an IP address literal rather than a domain.
fn is_ip_literal(host: &str) -> bool {
    host.starts_with('[') || host.contains(':') || host.parse::<Ipv4Addr>().is_ok()
}

/// The domain without one trailing dot, if it is a lookup candidate.
fn candidate(domain: &str) -> Option<&str> {
    let d = domain.strip_suffix('.').unwrap_or(domain);
    if d.is_empty()
        || d.len() > MAX_DOMAIN
        || d.split('.').any(str::is_empty)
        || is_ip_literal(d)
        || !d.bytes().all(|b| b.is_ascii() && !b.is_ascii_uppercase())
    {
        return None;
    }
    Some(d)
}

/// Byte offset in `d` where the public suffix starts.
fn suffix_start(d: &str) -> usize {
    // Label starts, from the leftmost label to the rightmost.
    let starts = std::iter::once(0).chain(d.match_indices('.').map(|(i, _)| i + 1));
    let mut best: Option<usize> = None; // start of the longest matching rule
    for start in starts {
        let s = &d[start..];
        let f = flags(s);
        if f & EXCEPTION != 0 {
            // The public suffix is the exception rule minus its leftmost label.
            return s.find('.').map_or(d.len(), |dot| start + dot + 1);
        }
        // `*.parent` matches `label.parent`: is `s` minus its first label a wildcard rule?
        let wildcard = s
            .find('.')
            .is_some_and(|dot| flags(&s[dot + 1..]) & WILDCARD != 0);
        if best.is_none() && (f & NORMAL != 0 || wildcard) {
            // Suffixes are visited longest first, so the first match has the most labels.
            best = Some(start);
        }
    }
    // The implicit rule `*`: the rightmost label.
    best.unwrap_or_else(|| d.rfind('.').map_or(0, |i| i + 1))
}

/// The public suffix of `domain` (ASCII, lower case, as [`Host::Domain`] holds it), as a
/// slice of `domain`. `None` for IP literals, empty labels, upper case or non-ASCII input.
///
/// ```
/// assert_eq!(resincore_url::public_suffix("www.example.co.uk"), Some("co.uk"));
/// assert_eq!(resincore_url::public_suffix("example.unknowntld"), Some("unknowntld"));
/// ```
pub fn public_suffix(domain: &str) -> Option<&str> {
    let d = candidate(domain)?;
    domain.get(suffix_start(d)..)
}

/// Whether `domain` is itself a public suffix (cookies may not be set on it).
pub fn is_public_suffix(domain: &str) -> bool {
    candidate(domain).is_some_and(|d| suffix_start(d) == 0)
}

/// The registrable domain ("eTLD+1") of `domain`: its public suffix plus one more label, as
/// a slice of `domain`. `None` when `domain` is a public suffix, an IP literal or not a
/// lookup candidate (see [`public_suffix`]).
///
/// ```
/// assert_eq!(resincore_url::registrable_domain("a.b.example.co.uk"), Some("example.co.uk"));
/// assert_eq!(resincore_url::registrable_domain("co.uk"), None);
/// ```
pub fn registrable_domain(domain: &str) -> Option<&str> {
    let d = candidate(domain)?;
    let start = suffix_start(d);
    if start == 0 {
        return None;
    }
    // `start - 1` is the dot before the suffix; the label before it starts after the
    // previous dot.
    let head = d.get(..start - 1)?;
    let rd_start = head.rfind('.').map_or(0, |i| i + 1);
    domain.get(rd_start..)
}

impl Host {
    /// The registrable domain of a domain host; `None` for IP addresses, opaque and empty
    /// hosts, and public suffixes.
    pub fn registrable_domain(&self) -> Option<&str> {
        match self {
            Host::Domain(d) => registrable_domain(d),
            _ => None,
        }
    }
}

/// A site (HTML Standard "site"): the scheme and the registrable domain of a tuple origin,
/// or its host when there is no registrable domain (IP addresses, public suffixes).
/// Ports are not part of a site.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Site {
    scheme: String,
    host: String,
}

impl Site {
    /// The scheme (`https`).
    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    /// The registrable domain, or the serialized host when there is none.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// Whether `other` is the same site, ignoring the scheme ("schemelessly same site").
    pub fn same_site_schemeless(&self, other: &Site) -> bool {
        self.host == other.host
    }

    /// Parses a serialization made by [`Site`]'s `Display` (`https://example.com`).
    pub fn parse(s: &str) -> Option<Site> {
        let (scheme, host) = s.split_once("://")?;
        if scheme.is_empty()
            || host.is_empty()
            || !scheme
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"+-.".contains(&b))
            || host.bytes().any(|b| b == b'/' || b <= b' ')
        {
            return None;
        }
        Some(Site {
            scheme: scheme.to_owned(),
            host: host.to_owned(),
        })
    }
}

impl fmt::Display for Site {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}://{}", self.scheme, self.host)
    }
}

/// The site of `url`, or `None` when its origin is opaque (`data:`, `file:` and other
/// schemes without a tuple origin).
///
/// ```
/// let url = resincore_url::Url::parse("https://a.b.example.co.uk:8443/x").unwrap();
/// assert_eq!(resincore_url::site(&url).unwrap().to_string(), "https://example.co.uk");
/// ```
pub fn site(url: &Url) -> Option<Site> {
    if url.origin().is_opaque() {
        return None;
    }
    let host = url.host()?;
    let host = match host {
        Host::Domain(d) => registrable_domain(d).unwrap_or(d).to_owned(),
        other => other.to_string(),
    };
    Some(Site {
        scheme: url.scheme().to_owned(),
        host,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_sorted_and_well_formed() {
        const { assert!(table::RULE_COUNT > 5000) };
        assert_eq!(table::STARTS.len(), table::RULE_COUNT + 1);
        assert_eq!(table::FLAGS.len(), table::RULE_COUNT);
        let mut prev: Option<&str> = None;
        for i in 0..table::RULE_COUNT {
            let r = rule(i).unwrap_or_default();
            assert!(!r.is_empty() && r.is_ascii(), "rule {i}");
            assert!(prev.is_none_or(|p| p < r), "rule {i} out of order");
            assert_ne!(table::FLAGS[i] & (NORMAL | WILDCARD | EXCEPTION), 0);
            prev = Some(r);
        }
    }
}
