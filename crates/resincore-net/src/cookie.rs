//! Cookies (RFC 6265bis, phase-3 design §11.2).
//!
//! - [`parse_set_cookie`]: the `Set-Cookie` parsing algorithm (§5.6), including the cookie
//!   date algorithm ([`parse_cookie_date`], §5.1.1) and the 400-day cap on expiry.
//! - [`CookieJar`]: the storage model (§5.7) and the retrieval algorithm (§5.8), with
//!   domain matching through the Public Suffix List (a `Domain` that is a public suffix is
//!   refused unless it equals the host), `Secure`, `HttpOnly`, `SameSite` (default `Lax`),
//!   the `__Secure-` / `__Host-` prefixes, "leave secure cookies alone", and the limits of
//!   design §11.2: 4 KiB per cookie, 180 per site, 3,000 in all.
//! - Third-party cookies are partitioned by top-level site (ARCHITECTURE §13.3): a cookie
//!   set or read in a cross-site context carries the top-level site as its partition and is
//!   only visible under that same top-level site.
//!
//! Every function takes the current time (`now`, Unix seconds) as a parameter. Renderers
//! never see cookies in phase 3: there is no non-HTTP API.

use std::collections::HashMap;

use resincore_url::{Host, Url};

/// Largest `name` + `value`, in bytes (RFC 6265bis §5.6 step 5, design §11.2).
pub const MAX_NAME_VALUE: usize = 4096;
/// Largest attribute value, in bytes (RFC 6265bis §5.6).
pub const MAX_ATTRIBUTE_VALUE: usize = 1024;
/// Most cookies per site (registrable domain).
pub const MAX_PER_SITE: usize = 180;
/// Most cookies in the jar.
pub const MAX_TOTAL: usize = 3000;
/// Longest time a cookie may live: 400 days (RFC 6265bis §5.5).
pub const MAX_AGE_CAP: u64 = 400 * 24 * 60 * 60;
/// Longest `Set-Cookie` value looked at; longer ones are ignored.
pub const MAX_SET_COOKIE_LEN: usize = 16 * 1024;

/// The `SameSite` attribute.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SameSite {
    /// `SameSite=None`: sent cross-site (requires `Secure`).
    None,
    /// `SameSite=Lax`: sent cross-site only on top-level navigations with a safe method.
    Lax,
    /// `SameSite=Strict`: never sent cross-site.
    Strict,
    /// No (valid) attribute: treated as `Lax` (design §11.2).
    Default,
}

impl SameSite {
    /// Stable number for storage.
    pub fn to_u8(self) -> u8 {
        match self {
            SameSite::None => 0,
            SameSite::Lax => 1,
            SameSite::Strict => 2,
            SameSite::Default => 3,
        }
    }

    /// Inverse of [`SameSite::to_u8`]; unknown values read as `Default`.
    pub fn from_u8(v: u8) -> SameSite {
        match v {
            0 => SameSite::None,
            1 => SameSite::Lax,
            2 => SameSite::Strict,
            _ => SameSite::Default,
        }
    }
}

/// A parsed `Set-Cookie` header (RFC 6265bis §5.6), before the storage model runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetCookie {
    /// Cookie name (may be empty).
    pub name: String,
    /// Cookie value.
    pub value: String,
    /// Expiry from `Max-Age` (preferred) or `Expires`, Unix seconds, already capped at 400
    /// days from `now`. `None` = session cookie.
    pub expires: Option<u64>,
    /// The last `Domain` attribute, without a leading dot, lower case. `None` if absent.
    pub domain: Option<String>,
    /// The last `Path` attribute if it starts with `/`.
    pub path: Option<String>,
    /// `Secure` present.
    pub secure: bool,
    /// `HttpOnly` present.
    pub http_only: bool,
    /// `SameSite` (last valid occurrence wins; an unknown value means `Default`).
    pub same_site: SameSite,
}

fn is_wsp(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// Parse a `Set-Cookie` value (RFC 6265bis §5.6). `None` means "ignore the cookie".
pub fn parse_set_cookie(header: &str, now: u64) -> Option<SetCookie> {
    if header.len() > MAX_SET_COOKIE_LEN {
        return None;
    }
    // Step 1: CTLs other than HTAB make the whole header invalid.
    if header
        .bytes()
        .any(|b| (b < 0x20 && b != b'\t') || b == 0x7F)
    {
        return None;
    }
    let (pair, attrs) = match header.find(';') {
        Some(i) => (&header[..i], &header[i..]),
        None => (header, ""),
    };
    let (name, value) = match pair.find('=') {
        Some(i) => (&pair[..i], &pair[i + 1..]),
        None => ("", pair),
    };
    let (name, value) = (name.trim_matches(is_wsp), value.trim_matches(is_wsp));
    if name.len() + value.len() > MAX_NAME_VALUE || (name.is_empty() && value.is_empty()) {
        return None;
    }
    let mut out = SetCookie {
        name: name.to_owned(),
        value: value.to_owned(),
        expires: None,
        domain: None,
        path: None,
        secure: false,
        http_only: false,
        same_site: SameSite::Default,
    };
    let mut max_age: Option<u64> = None;
    let mut expires: Option<u64> = None;
    let cap = now.saturating_add(MAX_AGE_CAP);
    for av in attrs.split(';').skip(1) {
        let (an, aval) = match av.find('=') {
            Some(i) => (&av[..i], &av[i + 1..]),
            None => (av, ""),
        };
        let (an, aval) = (an.trim_matches(is_wsp), aval.trim_matches(is_wsp));
        if aval.len() > MAX_ATTRIBUTE_VALUE {
            continue;
        }
        if an.eq_ignore_ascii_case("expires") {
            if let Some(t) = parse_cookie_date(aval) {
                expires = Some(t.min(cap));
            }
        } else if an.eq_ignore_ascii_case("max-age") {
            if let Some(t) = parse_max_age(aval, now) {
                max_age = Some(t.min(cap));
            }
        } else if an.eq_ignore_ascii_case("domain") {
            // An empty Domain is ignored (§5.6.3: "SHOULD ignore the cookie-av entirely").
            if !aval.is_empty() {
                let d = aval.strip_prefix('.').unwrap_or(aval);
                out.domain = Some(d.to_ascii_lowercase());
            }
        } else if an.eq_ignore_ascii_case("path") {
            out.path = aval.starts_with('/').then(|| aval.to_owned());
        } else if an.eq_ignore_ascii_case("secure") {
            out.secure = true;
        } else if an.eq_ignore_ascii_case("httponly") {
            out.http_only = true;
        } else if an.eq_ignore_ascii_case("samesite") {
            out.same_site = if aval.eq_ignore_ascii_case("none") {
                SameSite::None
            } else if aval.eq_ignore_ascii_case("strict") {
                SameSite::Strict
            } else if aval.eq_ignore_ascii_case("lax") {
                SameSite::Lax
            } else {
                SameSite::Default
            };
        }
    }
    out.expires = max_age.or(expires);
    Some(out)
}

/// `Max-Age` (§5.6.2): `-`? DIGIT+; zero or negative means "already expired" (time 0).
fn parse_max_age(v: &str, now: u64) -> Option<u64> {
    let (neg, digits) = match v.strip_prefix('-') {
        Some(d) => (true, d),
        None => (false, v),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = digits.bytes().fold(0u64, |acc, b| {
        acc.saturating_mul(10).saturating_add(u64::from(b - b'0'))
    });
    if neg || n == 0 {
        Some(0)
    } else {
        Some(now.saturating_add(n))
    }
}

fn is_date_delimiter(b: u8) -> bool {
    matches!(b, 0x09 | 0x20..=0x2F | 0x3B..=0x40 | 0x5B..=0x60 | 0x7B..=0x7E)
}

/// `1*max DIGIT` at the start of `t`, then nothing or a non-digit. Returns the value.
fn leading_digits(t: &[u8], min: usize, max: usize) -> Option<u32> {
    let n = t.iter().take_while(|b| b.is_ascii_digit()).count();
    if n < min || n > max {
        return None;
    }
    Some(
        t[..n]
            .iter()
            .fold(0u32, |acc, b| acc * 10 + u32::from(b - b'0')),
    )
}

/// `hms-time` (§5.1.1): `h:m:s` with 1–2 digits each, then optional non-digits.
fn parse_time(t: &[u8]) -> Option<(u32, u32, u32)> {
    let mut parts = [0u32; 3];
    let mut rest = t;
    for (i, part) in parts.iter_mut().enumerate() {
        let n = rest.iter().take_while(|b| b.is_ascii_digit()).count();
        if n == 0 || n > 2 {
            return None;
        }
        *part = rest[..n]
            .iter()
            .fold(0u32, |acc, b| acc * 10 + u32::from(b - b'0'));
        rest = &rest[n..];
        if i < 2 {
            rest = rest.strip_prefix(b":")?;
        }
    }
    if rest.first().is_some_and(u8::is_ascii_digit) {
        return None;
    }
    Some((parts[0], parts[1], parts[2]))
}

const MONTHS: [&[u8; 3]; 12] = [
    b"jan", b"feb", b"mar", b"apr", b"may", b"jun", b"jul", b"aug", b"sep", b"oct", b"nov", b"dec",
];

/// The cookie-date algorithm (RFC 6265bis §5.1.1). Returns Unix seconds, or `None` when the
/// date is invalid. Dates before 1970 return 0 (already expired).
pub fn parse_cookie_date(s: &str) -> Option<u64> {
    let mut time = None;
    let mut day = None;
    let mut month = None;
    let mut year = None;
    for token in s.as_bytes().split(|&b| is_date_delimiter(b)) {
        if token.is_empty() {
            continue;
        }
        if time.is_none() {
            if let Some(t) = parse_time(token) {
                time = Some(t);
                continue;
            }
        }
        if day.is_none() {
            if let Some(d) = leading_digits(token, 1, 2) {
                day = Some(d);
                continue;
            }
        }
        if month.is_none() && token.len() >= 3 {
            let prefix = [
                token[0].to_ascii_lowercase(),
                token[1].to_ascii_lowercase(),
                token[2].to_ascii_lowercase(),
            ];
            if let Some(m) = MONTHS.iter().position(|m| **m == prefix) {
                month = Some(m as u32 + 1);
                continue;
            }
        }
        if year.is_none() {
            if let Some(y) = leading_digits(token, 2, 4) {
                year = Some(y);
                continue;
            }
        }
    }
    let (h, mi, sec) = time?;
    let (day, month, mut year) = (day?, month?, year?);
    if (70..=99).contains(&year) {
        year += 1900;
    } else if year <= 69 {
        year += 2000;
    }
    if !(1..=31).contains(&day) || year < 1601 || h > 23 || mi > 59 || sec > 59 {
        return None;
    }
    if day > days_in_month(year, month) {
        return None; // e.g. 30 February: not a date
    }
    let days = days_from_civil(i64::from(year), month, day);
    let secs = days * 86_400 + i64::from(h) * 3600 + i64::from(mi) * 60 + i64::from(sec);
    Some(u64::try_from(secs).unwrap_or(0))
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date (H. Hinnant's algorithm).
pub(crate) fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// A stored cookie, as kept in the jar and persisted through [`crate::NetStore`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredCookie {
    /// Name.
    pub name: String,
    /// Value.
    pub value: String,
    /// Domain (host for host-only cookies), lower case ASCII.
    pub domain: String,
    /// Sent only to exactly `domain` (no `Domain` attribute).
    pub host_only: bool,
    /// Path.
    pub path: String,
    /// Sent only over secure schemes.
    pub secure: bool,
    /// Not visible to non-HTTP APIs.
    pub http_only: bool,
    /// `SameSite`.
    pub same_site: SameSite,
    /// Top-level site the cookie is partitioned under; `None` for first-party cookies.
    pub partition: Option<String>,
    /// Creation time (Unix seconds).
    pub creation: u64,
    /// Last time it was sent or set (Unix seconds).
    pub last_access: u64,
    /// Expiry (Unix seconds); `None` for session cookies, which are never persisted.
    pub expires: Option<u64>,
}

impl StoredCookie {
    /// Whether the cookie outlives the session (has an expiry).
    pub fn is_persistent(&self) -> bool {
        self.expires.is_some()
    }

    fn is_expired(&self, now: u64) -> bool {
        self.expires.is_some_and(|e| e <= now)
    }

    fn same_key(&self, other: &StoredCookie) -> bool {
        self.name == other.name
            && self.domain == other.domain
            && self.host_only == other.host_only
            && self.path == other.path
            && self.partition == other.partition
    }

    fn key(&self) -> CookieKey {
        CookieKey {
            name: self.name.clone(),
            domain: self.domain.clone(),
            host_only: self.host_only,
            path: self.path.clone(),
            partition: self.partition.clone(),
        }
    }
}

/// What identifies a stored cookie: a new cookie with the same key replaces the old one.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CookieKey {
    /// Name.
    pub name: String,
    /// Domain.
    pub domain: String,
    /// Host-only flag.
    pub host_only: bool,
    /// Path.
    pub path: String,
    /// Partition (top-level site) or `None`.
    pub partition: Option<String>,
}

/// A change to persist. Only persistent cookies are written; removals are reported for any
/// persistent cookie that left the jar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CookieChange {
    /// Insert or replace the cookie with this key.
    Upsert(StoredCookie),
    /// Delete the cookie with this key.
    Remove(CookieKey),
}

/// Why a `Set-Cookie` was ignored (for tests and diagnostics).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CookieRejected {
    /// The header failed to parse.
    Syntax,
    /// The request URL has no domain or IP host, or credentials were omitted.
    NoHost,
    /// `Domain` is a public suffix other than the host, or does not domain-match the host.
    Domain,
    /// `Secure` cookie from an insecure scheme, or an insecure cookie would overwrite or
    /// shadow a secure one.
    Secure,
    /// `SameSite=None` without `Secure`, or a `SameSite` cookie from a cross-site
    /// subresource.
    SameSite,
    /// `__Secure-` / `__Host-` prefix rules failed, or an empty name hides a prefix.
    Prefix,
    /// Already expired: the cookie was removed (if present) and not stored.
    Expired,
    /// Script set an `HttpOnly` cookie or tried to replace one (§5.7 steps 9 and 12).
    HttpOnly,
}

/// How a request relates to the cookies it may carry (RFC 6265bis §5.2, §5.8).
#[derive(Clone, Copy, Debug)]
pub struct CookieContext<'a> {
    /// The request URL.
    pub url: &'a Url,
    /// Whether the request is same-site for cookies (its site equals the top-level site and
    /// the initiator's site).
    pub same_site: bool,
    /// Whether the request navigates a top-level traversable.
    pub top_level_navigation: bool,
    /// Whether the method is safe (`GET`, `HEAD`).
    pub safe_method: bool,
    /// Partition key: the top-level site when the request is third-party, else `None`.
    pub partition: Option<&'a str>,
}

fn is_secure_scheme(url: &Url) -> bool {
    matches!(url.scheme(), "https" | "wss")
}

/// The canonical host of a URL for cookies, and whether it is an IP address.
fn cookie_host(url: &Url) -> Option<(String, bool)> {
    match url.host()? {
        Host::Domain(d) => Some((d.clone(), false)),
        h @ (Host::Ipv4(_) | Host::Ipv6(_)) => Some((h.to_string(), true)),
        Host::Opaque(_) | Host::Empty => None,
    }
}

/// Domain matching (RFC 6265bis §5.1.3).
pub fn domain_match(host: &str, domain: &str, host_is_ip: bool) -> bool {
    if host == domain {
        return true;
    }
    !host_is_ip
        && host.len() > domain.len()
        && host.ends_with(domain)
        && host.as_bytes().get(host.len() - domain.len() - 1) == Some(&b'.')
}

/// Path matching (RFC 6265bis §5.1.4).
pub fn path_match(request_path: &str, cookie_path: &str) -> bool {
    request_path == cookie_path
        || (request_path.starts_with(cookie_path)
            && (cookie_path.ends_with('/')
                || request_path.as_bytes().get(cookie_path.len()) == Some(&b'/')))
}

/// The default-path of a URL (RFC 6265bis §5.1.4).
pub fn default_path(url: &Url) -> String {
    let path = url.path();
    if !path.starts_with('/') {
        return "/".into();
    }
    match path.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => path[..i].to_owned(),
    }
}

/// The key cookies are grouped and limited by: the registrable domain, or the domain
/// itself when it has none (IP addresses, public suffix hosts).
fn site_key(domain: &str) -> &str {
    resincore_url::registrable_domain(domain).unwrap_or(domain)
}

fn starts_with_ignore_case(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

/// The cookie store.
#[derive(Debug, Default)]
pub struct CookieJar {
    /// Cookies grouped by [`site_key`] of their domain.
    sites: HashMap<String, Vec<StoredCookie>>,
    total: usize,
    changes: Vec<CookieChange>,
}

impl CookieJar {
    /// An empty jar.
    pub fn new() -> CookieJar {
        CookieJar::default()
    }

    /// A jar holding `cookies` (from [`crate::NetStore::load_cookies`]); expired cookies
    /// and cookies over the limits are dropped (and reported as removals).
    pub fn from_stored(cookies: Vec<StoredCookie>, now: u64) -> CookieJar {
        let mut jar = CookieJar::new();
        for c in cookies {
            if c.is_expired(now) || c.name.len() + c.value.len() > MAX_NAME_VALUE {
                jar.changes.push(CookieChange::Remove(c.key()));
                continue;
            }
            jar.insert(c, now, false);
        }
        jar
    }

    /// Number of cookies (including expired ones not yet evicted).
    pub fn len(&self) -> usize {
        self.total
    }

    /// Whether the jar is empty.
    pub fn is_empty(&self) -> bool {
        self.total == 0
    }

    /// Every cookie, in no particular order.
    pub fn iter(&self) -> impl Iterator<Item = &StoredCookie> {
        self.sites.values().flatten()
    }

    /// Changes since the last call, to hand to [`crate::NetStore::save_cookie_changes`].
    pub fn take_changes(&mut self) -> Vec<CookieChange> {
        std::mem::take(&mut self.changes)
    }

    fn record_upsert(&mut self, c: &StoredCookie) {
        if c.is_persistent() {
            self.changes.push(CookieChange::Upsert(c.clone()));
        }
    }

    fn record_remove(&mut self, c: &StoredCookie) {
        if c.is_persistent() {
            self.changes.push(CookieChange::Remove(c.key()));
        }
    }

    /// Run the storage model (RFC 6265bis §5.7) for one `Set-Cookie` value received in
    /// response to a request described by `ctx`.
    pub fn set_from_header(
        &mut self,
        ctx: &CookieContext<'_>,
        header: &str,
        now: u64,
    ) -> Result<(), CookieRejected> {
        let parsed = parse_set_cookie(header, now).ok_or(CookieRejected::Syntax)?;
        self.store(ctx, parsed, now)
    }

    /// The storage model for an already parsed cookie.
    pub fn store(
        &mut self,
        ctx: &CookieContext<'_>,
        sc: SetCookie,
        now: u64,
    ) -> Result<(), CookieRejected> {
        self.store_from(ctx, sc, now, false)
    }

    /// `document.cookie = header` of the top-level document at `url` (a "non-HTTP" API,
    /// RFC 6265bis §5.7: no `HttpOnly`, and an `HttpOnly` cookie is never replaced).
    pub fn set_from_script(
        &mut self,
        url: &Url,
        header: &str,
        now: u64,
    ) -> Result<(), CookieRejected> {
        let parsed = parse_set_cookie(header, now).ok_or(CookieRejected::Syntax)?;
        let ctx = CookieContext {
            url,
            same_site: true,
            top_level_navigation: false,
            safe_method: true,
            partition: None,
        };
        self.store_from(&ctx, parsed, now, true)
    }

    /// The cookies the top-level document at `url` reads with `document.cookie` (no
    /// `HttpOnly`).
    pub fn script_cookies(&mut self, url: &Url, now: u64) -> String {
        let ctx = CookieContext {
            url,
            same_site: true,
            top_level_navigation: true,
            safe_method: true,
            partition: None,
        };
        self.cookie_string(&ctx, now, true).unwrap_or_default()
    }

    fn store_from(
        &mut self,
        ctx: &CookieContext<'_>,
        sc: SetCookie,
        now: u64,
        script: bool,
    ) -> Result<(), CookieRejected> {
        if script && sc.http_only {
            return Err(CookieRejected::HttpOnly);
        }
        let (host, host_is_ip) = cookie_host(ctx.url).ok_or(CookieRejected::NoHost)?;
        let secure_request = is_secure_scheme(ctx.url);

        // Domain (§5.7 steps 5–7), with the Public Suffix List.
        let mut domain_attr = sc.domain.clone().unwrap_or_default();
        if !domain_attr.is_ascii() {
            domain_attr = Url::parse(&format!("http://{domain_attr}/"))
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
                .ok_or(CookieRejected::Domain)?;
        }
        if !domain_attr.is_empty() && resincore_url::is_public_suffix(&domain_attr) {
            if domain_attr == host {
                domain_attr.clear();
            } else {
                return Err(CookieRejected::Domain);
            }
        }
        let (domain, host_only) = if domain_attr.is_empty() {
            (host.clone(), true)
        } else {
            if !domain_match(&host, &domain_attr, host_is_ip) {
                return Err(CookieRejected::Domain);
            }
            (domain_attr, false)
        };
        let path = sc.path.clone().unwrap_or_else(|| default_path(ctx.url));

        // Secure (§5.7 step 10).
        if sc.secure && !secure_request {
            return Err(CookieRejected::Secure);
        }
        // SameSite (§5.7 steps 13–14).
        if sc.same_site != SameSite::None && !ctx.same_site && !ctx.top_level_navigation {
            return Err(CookieRejected::SameSite);
        }
        if sc.same_site == SameSite::None && !sc.secure {
            return Err(CookieRejected::SameSite);
        }
        // Prefixes (§5.7 steps 15–17; case-insensitive as in the current draft).
        if sc.name.is_empty()
            && (starts_with_ignore_case(&sc.value, "__secure-")
                || starts_with_ignore_case(&sc.value, "__host-"))
        {
            return Err(CookieRejected::Prefix);
        }
        if starts_with_ignore_case(&sc.name, "__secure-") && !sc.secure {
            return Err(CookieRejected::Prefix);
        }
        if starts_with_ignore_case(&sc.name, "__host-")
            && !(sc.secure && host_only && sc.domain.is_none() && path == "/")
        {
            return Err(CookieRejected::Prefix);
        }

        let partition = ctx.partition.map(str::to_owned);
        let key = site_key(&domain).to_owned();

        // Leave secure cookies alone (§5.7 step 11): an insecure cookie may not overwrite or
        // shadow a secure cookie of the same name.
        if !sc.secure && !secure_request {
            let shadows = self.sites.get(&key).is_some_and(|v| {
                v.iter().any(|c| {
                    c.secure
                        && c.name == sc.name
                        && c.partition == partition
                        && (domain_match(&c.domain, &domain, false)
                            || domain_match(&domain, &c.domain, false))
                        && path_match(&path, &c.path)
                })
            });
            if shadows {
                return Err(CookieRejected::Secure);
            }
        }

        let cookie = StoredCookie {
            name: sc.name,
            value: sc.value,
            domain,
            host_only,
            path,
            secure: sc.secure,
            http_only: sc.http_only,
            same_site: sc.same_site,
            partition,
            creation: now,
            last_access: now,
            expires: sc.expires,
        };
        // Replace an existing cookie with the same key, keeping its creation time.
        let mut creation = now;
        if let Some(list) = self.sites.get_mut(&key) {
            if let Some(i) = list.iter().position(|c| c.same_key(&cookie)) {
                if script && list[i].http_only {
                    return Err(CookieRejected::HttpOnly);
                }
                let old = list.swap_remove(i);
                self.total -= 1;
                creation = old.creation;
                if cookie.is_expired(now) || !cookie.is_persistent() {
                    self.record_remove(&old);
                }
            }
        }
        if cookie.is_expired(now) {
            return Err(CookieRejected::Expired);
        }
        let cookie = StoredCookie { creation, ..cookie };
        self.record_upsert(&cookie);
        self.insert(cookie, now, true);
        Ok(())
    }

    /// Insert and enforce the limits (§5.7 "remove excess cookies").
    fn insert(&mut self, cookie: StoredCookie, now: u64, record: bool) {
        let key = site_key(&cookie.domain).to_owned();
        let list = self.sites.entry(key.clone()).or_default();
        list.push(cookie);
        self.total += 1;
        if list.len() > MAX_PER_SITE {
            self.evict_site(&key, now, record);
        }
        if self.total > MAX_TOTAL {
            self.evict_total(now, record);
        }
    }

    /// Drop expired cookies of `key`, then the least recently used, down to the limit.
    fn evict_site(&mut self, key: &str, now: u64, record: bool) {
        let mut removed = Vec::new();
        if let Some(list) = self.sites.get_mut(key) {
            list.retain(|c| {
                let keep = !c.is_expired(now);
                if !keep {
                    removed.push(c.clone());
                }
                keep
            });
            while list.len() > MAX_PER_SITE {
                let Some(i) = oldest(list) else { break };
                removed.push(list.swap_remove(i));
            }
        }
        self.total -= removed.len();
        if record {
            for c in &removed {
                self.record_remove(c);
            }
        }
    }

    /// Drop expired cookies everywhere, then the least recently used, down to the limit.
    fn evict_total(&mut self, now: u64, record: bool) {
        let mut removed = Vec::new();
        for list in self.sites.values_mut() {
            list.retain(|c| {
                let keep = !c.is_expired(now);
                if !keep {
                    removed.push(c.clone());
                }
                keep
            });
        }
        self.total -= removed.len();
        while self.total > MAX_TOTAL {
            let victim = self
                .sites
                .iter()
                .filter_map(|(k, v)| oldest(v).map(|i| (k.clone(), i, v[i].last_access)))
                .min_by_key(|(_, _, t)| *t);
            let Some((k, i, _)) = victim else { break };
            if let Some(list) = self.sites.get_mut(&k) {
                removed.push(list.swap_remove(i));
                self.total -= 1;
            }
        }
        self.sites.retain(|_, v| !v.is_empty());
        if record {
            for c in &removed {
                self.record_remove(c);
            }
        }
    }

    /// The `Cookie` header for a request (RFC 6265bis §5.8), or `None` if no cookie applies.
    /// Updates the last-access time of the cookies sent.
    pub fn cookie_header(&mut self, ctx: &CookieContext<'_>, now: u64) -> Option<String> {
        self.cookie_string(ctx, now, false)
    }

    fn cookie_string(&mut self, ctx: &CookieContext<'_>, now: u64, script: bool) -> Option<String> {
        let (host, host_is_ip) = cookie_host(ctx.url)?;
        let secure_request = is_secure_scheme(ctx.url);
        let path = ctx.url.path();
        let key = site_key(&host).to_owned();
        let list = self.sites.get_mut(&key)?;
        let mut chosen: Vec<usize> = Vec::new();
        for (i, c) in list.iter().enumerate() {
            if c.is_expired(now)
                || c.partition.as_deref() != ctx.partition
                || (script && c.http_only)
            {
                continue;
            }
            let domain_ok = if c.host_only {
                host == c.domain
            } else {
                domain_match(&host, &c.domain, host_is_ip)
            };
            if !domain_ok || !path_match(path, &c.path) || (c.secure && !secure_request) {
                continue;
            }
            if !ctx.same_site {
                let allowed = match c.same_site {
                    SameSite::None => true,
                    SameSite::Strict => false,
                    SameSite::Lax | SameSite::Default => {
                        ctx.top_level_navigation && ctx.safe_method
                    }
                };
                if !allowed {
                    continue;
                }
            }
            chosen.push(i);
        }
        if chosen.is_empty() {
            return None;
        }
        // Longer paths first; equal lengths by earlier creation (§5.8.3 step 2).
        chosen.sort_by(|&a, &b| {
            list[b]
                .path
                .len()
                .cmp(&list[a].path.len())
                .then(list[a].creation.cmp(&list[b].creation))
        });
        let mut out = String::new();
        for &i in &chosen {
            let c = &mut list[i];
            c.last_access = now;
            if !out.is_empty() {
                out.push_str("; ");
            }
            if !c.name.is_empty() {
                out.push_str(&c.name);
                out.push('=');
            }
            out.push_str(&c.value);
        }
        Some(out)
    }

    /// Remove every cookie created at or after `since` (0 = all).
    pub fn clear_since(&mut self, since: u64) {
        let mut removed = Vec::new();
        for list in self.sites.values_mut() {
            list.retain(|c| {
                let keep = c.creation < since;
                if !keep {
                    removed.push(c.clone());
                }
                keep
            });
        }
        self.sites.retain(|_, v| !v.is_empty());
        self.total -= removed.len();
        for c in &removed {
            self.record_remove(c);
        }
    }
}

/// Index of the least recently used cookie of `list`.
fn oldest(list: &[StoredCookie]) -> Option<usize> {
    list.iter()
        .enumerate()
        .min_by_key(|(_, c)| (c.last_access, c.creation))
        .map(|(i, _)| i)
}

/// Fuzz body of `cookie_parse`: arbitrary `Set-Cookie` lines and dates never panic; parsed
/// cookies respect the size limits and the 400-day cap; the jar respects its limits and
/// never puts control characters into a `Cookie` header.
#[doc(hidden)]
pub fn fuzz_cookie_parse(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let now = 1_700_000_000u64;
    let _ = parse_cookie_date(&text);
    let urls = [
        "https://www.example.com/a/b",
        "http://example.com/",
        "https://sub.github.io/x",
        "http://127.0.0.1:8080/p",
    ];
    let urls: Vec<Url> = urls.iter().filter_map(|u| Url::parse(u).ok()).collect();
    let mut jar = CookieJar::new();
    for (i, line) in text.split('\n').take(256).enumerate() {
        if let Some(c) = parse_set_cookie(line, now) {
            assert!(c.name.len() + c.value.len() <= MAX_NAME_VALUE);
            assert!(!(c.name.is_empty() && c.value.is_empty()));
            assert!(c.expires.is_none_or(|e| e <= now + MAX_AGE_CAP));
            assert!(
                !c.name
                    .bytes()
                    .chain(c.value.bytes())
                    .any(|b| b < 0x20 && b != b'\t')
            );
        }
        let Some(url) = urls.get(i % urls.len().max(1)) else {
            continue;
        };
        let ctx = CookieContext {
            url,
            same_site: i % 3 != 0,
            top_level_navigation: i % 2 == 0,
            safe_method: true,
            partition: (i % 5 == 0).then_some("https://top.test"),
        };
        let _ = jar.set_from_header(&ctx, line, now + i as u64);
        assert!(jar.len() <= MAX_TOTAL);
        if let Some(h) = jar.cookie_header(&ctx, now + i as u64) {
            assert!(!h.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7F));
        }
    }
    let changes = jar.take_changes();
    let reloaded = CookieJar::from_stored(jar.iter().cloned().collect(), now);
    assert_eq!(reloaded.len(), jar.len());
    let _ = changes;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_cookies_never_touch_http_only() {
        let url = Url::parse("https://a.example/p/x").unwrap();
        let ctx = CookieContext {
            url: &url,
            same_site: true,
            top_level_navigation: true,
            safe_method: true,
            partition: None,
        };
        let mut jar = CookieJar::new();
        jar.set_from_header(&ctx, "sid=1; HttpOnly; Path=/", 10)
            .unwrap();
        jar.set_from_header(&ctx, "theme=dark; Path=/", 10).unwrap();
        assert_eq!(jar.script_cookies(&url, 11), "theme=dark");
        // Script may neither set nor replace an `HttpOnly` cookie.
        assert_eq!(
            jar.set_from_script(&url, "x=1; HttpOnly", 12),
            Err(CookieRejected::HttpOnly)
        );
        assert_eq!(
            jar.set_from_script(&url, "sid=2; Path=/", 12),
            Err(CookieRejected::HttpOnly)
        );
        jar.set_from_script(&url, "lang=th; Path=/", 12).unwrap();
        assert_eq!(jar.script_cookies(&url, 13), "theme=dark; lang=th");
        assert_eq!(
            jar.cookie_header(&ctx, 13).as_deref(),
            Some("sid=1; theme=dark; lang=th")
        );
    }

    #[test]
    fn cookie_dates() {
        // RFC 6265bis / RFC 2616 date shapes seen in the wild.
        let t = 784_111_777; // Sun, 06 Nov 1994 08:49:37 GMT
        assert_eq!(parse_cookie_date("Sun, 06 Nov 1994 08:49:37 GMT"), Some(t));
        assert_eq!(parse_cookie_date("Sunday, 06-Nov-94 08:49:37 GMT"), Some(t));
        assert_eq!(parse_cookie_date("Sun Nov  6 08:49:37 1994"), Some(t));
        assert_eq!(parse_cookie_date("6 november 1994 8:49:37"), Some(t));
        assert_eq!(
            parse_cookie_date("Wed, 09 Jun 2021 10:18:14 GMT"),
            Some(1_623_233_894)
        );
        assert_eq!(parse_cookie_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(parse_cookie_date("Fri, 01 Jan 1960 00:00:00 GMT"), Some(0));
        assert_eq!(
            parse_cookie_date("29 Feb 2024 00:00:00"),
            Some(1_709_164_800)
        );
        for bad in [
            "",
            "Sun, 06 Nov 1994",
            "06 Nov 1994 25:00:00",
            "32 Nov 1994 08:49:37",
            "30 Feb 2023 00:00:00",
            "06 Nov 1600 08:49:37",
            "06 Foo 1994 08:49:37",
            "06 Nov 12345 08:49:37",
        ] {
            assert_eq!(parse_cookie_date(bad), None, "{bad}");
        }
    }

    #[test]
    fn days_from_civil_matches_known_dates() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        assert_eq!(days_from_civil(1601, 1, 1), -134_774);
    }

    #[test]
    fn path_rules() {
        assert!(path_match("/", "/"));
        assert!(path_match("/a/b", "/a"));
        assert!(path_match("/a/b", "/a/"));
        assert!(!path_match("/ab", "/a"));
        assert!(!path_match("/", "/a"));
        let dp = |u: &str| default_path(&Url::parse(u).unwrap());
        assert_eq!(dp("http://a.test/"), "/");
        assert_eq!(dp("http://a.test/x"), "/");
        assert_eq!(dp("http://a.test/x/y"), "/x");
        assert_eq!(dp("http://a.test/x/y/"), "/x/y");
    }

    #[test]
    fn domain_rules() {
        assert!(domain_match("a.example.com", "example.com", false));
        assert!(domain_match("example.com", "example.com", false));
        assert!(!domain_match("aexample.com", "example.com", false));
        assert!(!domain_match("1.2.3.4", "2.3.4", true));
        assert!(domain_match("1.2.3.4", "1.2.3.4", true));
    }
}
