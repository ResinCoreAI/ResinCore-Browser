//! Private HTTP cache (RFC 9111, phase-3 design §11.3).
//!
//! - Storability (§3): `GET` only, final status, no `no-store`, no `Vary: *`, and either a
//!   positive freshness lifetime or a validator to revalidate with.
//! - Freshness (§4.2): `max-age`, else `Expires` − `Date`, else 10% of `Date` −
//!   `Last-Modified` capped at one day for heuristically cacheable statuses. Age per §4.2.3.
//! - `no-cache` (response or request, and `Pragma: no-cache` on the request) forces
//!   revalidation; stale entries are revalidated with `If-None-Match` / `If-Modified-Since`
//!   and a `304` refreshes the stored headers (§4.3.4).
//! - `Vary`: the request header values named by `Vary` are stored and must match.
//! - Keys are partitioned by top-level site. Size caps: total bytes (256 MiB by default),
//!   bytes per entry, entry count; least recently used entries go first.
//! - Storage: in memory, or with a directory, one body file per entry (`<id>.body`, ids are
//!   numbers, never URL bytes) plus an `index` file written atomically by [`HttpCache::flush`].
//!
//! Every function that needs the time takes it (`now`, Unix seconds).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::Headers;
use crate::cookie::parse_cookie_date;

/// Default total size of cached bodies (design §11.3).
pub const DEFAULT_MAX_BYTES: u64 = 256 * 1024 * 1024;
/// Most entries kept.
pub const MAX_ENTRIES: usize = 50_000;
/// Longest heuristic freshness lifetime (design §11.3: one day).
pub const MAX_HEURISTIC: u64 = 24 * 60 * 60;
/// Most stored headers per entry.
const MAX_STORED_HEADERS: usize = 128;
/// Longest header value considered when parsing cache directives.
const MAX_DIRECTIVE_LEN: usize = 8192;
/// Largest index file read.
const MAX_INDEX_BYTES: u64 = 256 * 1024 * 1024;
const INDEX_MAGIC: &[u8; 8] = b"PTNCACH1";
/// Shortest time between two index writes by [`HttpCache::flush_if_due`].
pub const FLUSH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);

/// Size limits of a cache.
#[derive(Clone, Copy, Debug)]
pub struct CacheConfig {
    /// Total bytes of bodies.
    pub max_bytes: u64,
    /// Largest body stored.
    pub max_entry_bytes: u64,
    /// Most entries.
    pub max_entries: usize,
}

impl Default for CacheConfig {
    fn default() -> Self {
        CacheConfig {
            max_bytes: DEFAULT_MAX_BYTES,
            max_entry_bytes: DEFAULT_MAX_BYTES / 8,
            max_entries: MAX_ENTRIES,
        }
    }
}

/// Parsed `Cache-Control` directives (the ones a private cache acts on).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheControl {
    /// `max-age` (first occurrence; an invalid value reads as 0, i.e. stale).
    pub max_age: Option<u64>,
    /// `no-store`.
    pub no_store: bool,
    /// `no-cache` (with or without a field list: treated as unqualified).
    pub no_cache: bool,
    /// `must-revalidate`.
    pub must_revalidate: bool,
    /// `private`.
    pub private: bool,
    /// `public`.
    pub public: bool,
}

/// Parse every `Cache-Control` value of `headers` (RFC 9111 §5.2). Unknown directives are
/// ignored; directive names are case-insensitive.
pub fn parse_cache_control(headers: &Headers) -> CacheControl {
    let mut cc = CacheControl::default();
    for value in headers.get_all("cache-control") {
        if value.len() > MAX_DIRECTIVE_LEN {
            continue;
        }
        for item in split_list(value) {
            let (name, arg) = match item.split_once('=') {
                Some((n, v)) => (n.trim(), Some(v.trim().trim_matches('"'))),
                None => (item.trim(), None),
            };
            if name.eq_ignore_ascii_case("max-age") {
                if cc.max_age.is_none() {
                    cc.max_age = Some(arg.and_then(parse_delta).unwrap_or(0));
                }
            } else if name.eq_ignore_ascii_case("no-store") {
                cc.no_store = true;
            } else if name.eq_ignore_ascii_case("no-cache") {
                cc.no_cache = true;
            } else if name.eq_ignore_ascii_case("must-revalidate") {
                cc.must_revalidate = true;
            } else if name.eq_ignore_ascii_case("private") {
                cc.private = true;
            } else if name.eq_ignore_ascii_case("public") {
                cc.public = true;
            }
        }
    }
    cc
}

/// Split a comma-separated list, keeping commas inside quoted strings.
fn split_list(value: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    for (i, b) in value.bytes().enumerate() {
        if quoted {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                quoted = false;
            }
        } else if b == b'"' {
            quoted = true;
        } else if b == b',' {
            if let Some(s) = value.get(start..i) {
                out.push(s);
            }
            start = i + 1;
        }
    }
    if let Some(s) = value.get(start..) {
        out.push(s);
    }
    out.retain(|s| !s.trim().is_empty());
    out
}

/// `delta-seconds`: digits only, saturating (RFC 9111 §1.2.2).
fn parse_delta(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(s.bytes().fold(0u64, |acc, b| {
        acc.saturating_mul(10).saturating_add(u64::from(b - b'0'))
    }))
}

/// An HTTP-date (RFC 9110 §5.6.7; all three formats are accepted).
pub fn parse_http_date(s: &str) -> Option<u64> {
    if s.len() > 64 {
        return None;
    }
    parse_cookie_date(s)
}

/// Statuses that may be cached with a heuristic lifetime (RFC 9110 §15.1).
fn heuristically_cacheable(status: u16) -> bool {
    matches!(
        status,
        200 | 203 | 204 | 300 | 301 | 308 | 404 | 405 | 410 | 414 | 501
    )
}

/// The freshness lifetime of a response (RFC 9111 §4.2.1), in seconds.
pub fn freshness_lifetime(status: u16, headers: &Headers, response_time: u64) -> u64 {
    let cc = parse_cache_control(headers);
    if let Some(max_age) = cc.max_age {
        return max_age;
    }
    let date = headers
        .get("date")
        .and_then(parse_http_date)
        .unwrap_or(response_time);
    if let Some(expires) = headers.get("expires") {
        // An invalid Expires means "already expired".
        return parse_http_date(expires).map_or(0, |e| e.saturating_sub(date));
    }
    if heuristically_cacheable(status) {
        if let Some(lm) = headers.get("last-modified").and_then(parse_http_date) {
            return (date.saturating_sub(lm) / 10).min(MAX_HEURISTIC);
        }
    }
    0
}

/// The current age of a stored response (RFC 9111 §4.2.3).
pub fn current_age(headers: &Headers, request_time: u64, response_time: u64, now: u64) -> u64 {
    let date = headers
        .get("date")
        .and_then(parse_http_date)
        .unwrap_or(response_time);
    let age_value = headers.get("age").and_then(parse_delta).unwrap_or(0);
    let apparent_age = response_time.saturating_sub(date);
    let response_delay = response_time.saturating_sub(request_time);
    let corrected_age_value = age_value.saturating_add(response_delay);
    let corrected_initial_age = apparent_age.max(corrected_age_value);
    let resident_time = now.saturating_sub(response_time);
    corrected_initial_age.saturating_add(resident_time)
}

/// Whether a response may be stored (RFC 9111 §3) for a `GET` with `request_headers`.
pub fn is_storable(status: u16, request_headers: &Headers, headers: &Headers, now: u64) -> bool {
    if !(200..600).contains(&status) || status == 206 || status == 304 {
        return false;
    }
    let cc = parse_cache_control(headers);
    if cc.no_store || parse_cache_control(request_headers).no_store {
        return false;
    }
    if vary_names(headers).is_none() {
        return false; // Vary: *
    }
    let explicit = cc.max_age.is_some() || headers.contains("expires") || cc.public;
    if !explicit && !heuristically_cacheable(status) {
        return false;
    }
    let lifetime = if cc.no_cache {
        0
    } else {
        freshness_lifetime(status, headers, now)
    };
    lifetime > 0 || has_validator(headers)
}

fn has_validator(headers: &Headers) -> bool {
    headers.contains("etag") || headers.contains("last-modified")
}

/// Lower-case header names listed in `Vary`, or `None` for `Vary: *`.
fn vary_names(headers: &Headers) -> Option<Vec<String>> {
    let mut names = Vec::new();
    for v in headers.get_all("vary") {
        for name in v.split(',') {
            let name = name.trim();
            if name == "*" {
                return None;
            }
            if !name.is_empty() && names.len() < 32 {
                names.push(name.to_ascii_lowercase());
            }
        }
    }
    Some(names)
}

/// The combined value of `name` in `headers`, whitespace normalized (RFC 9111 §4.1).
fn normalized(headers: &Headers, name: &str) -> Option<String> {
    let mut parts = headers.get_all(name).peekable();
    parts.peek()?;
    let joined: Vec<&str> = parts.collect();
    let joined = joined.join(",");
    Some(
        joined
            .split(',')
            .map(|p| p.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect::<Vec<_>>()
            .join(","),
    )
}

/// Cache key: partition (top-level site) and URL without fragment.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CacheKey {
    /// Top-level site serialization.
    pub partition: String,
    /// Request URL without fragment.
    pub url: String,
}

/// A response served from the cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedResponse {
    /// Status.
    pub status: u16,
    /// Stored headers (refreshed by any `304`).
    pub headers: Headers,
    /// Body.
    pub body: Vec<u8>,
}

/// The result of a lookup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lookup {
    /// Nothing usable stored.
    Miss,
    /// A fresh response: serve it without contacting the server.
    Fresh(CachedResponse),
    /// A stored response that must be revalidated first: send the request with these
    /// conditional headers; on `304` call [`HttpCache::freshen`].
    Stale(Vec<(String, String)>),
}

#[derive(Clone, Debug)]
struct Entry {
    id: u64,
    status: u16,
    headers: Headers,
    /// Request header values named by `Vary`.
    vary: Vec<(String, Option<String>)>,
    request_time: u64,
    response_time: u64,
    /// When the entry was first stored (for `ClearData`).
    stored: u64,
    size: u64,
    /// LRU clock value of the last use.
    used: u64,
    /// Body kept in memory when the cache has no directory.
    body: Option<Vec<u8>>,
}

/// The cache.
#[derive(Debug)]
pub struct HttpCache {
    config: CacheConfig,
    dir: Option<PathBuf>,
    entries: HashMap<CacheKey, Entry>,
    total: u64,
    next_id: u64,
    clock: u64,
    dirty: bool,
    last_flush: Option<std::time::Instant>,
}

/// Hop-by-hop and per-connection headers never stored (RFC 9111 §3.1), plus `Set-Cookie`.
const NOT_STORED: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-connection",
    "te",
    "transfer-encoding",
    "upgrade",
    "proxy-authenticate",
    "proxy-authorization",
    "trailer",
    "set-cookie",
    "set-cookie2",
];

/// Headers a `304` may not overwrite (RFC 9111 §3.2: framing is the stored response's).
const NOT_UPDATED: &[&str] = &["content-length", "content-encoding", "transfer-encoding"];

fn storable_headers(headers: &Headers) -> Headers {
    let mut out = Headers::new();
    for (n, v) in headers.iter().take(MAX_STORED_HEADERS) {
        if !NOT_STORED.iter().any(|x| x.eq_ignore_ascii_case(n)) {
            out.push_unchecked(n.to_owned(), v.to_owned());
        }
    }
    out
}

impl HttpCache {
    /// A cache in memory (`dir = None`) or in `dir`, loading any index found there. A
    /// damaged index is discarded (the cache starts empty).
    pub fn new(config: CacheConfig, dir: Option<PathBuf>) -> HttpCache {
        let mut cache = HttpCache {
            config,
            dir,
            entries: HashMap::new(),
            total: 0,
            next_id: 1,
            clock: 0,
            dirty: false,
            last_flush: None,
        };
        if let Some(dir) = cache.dir.clone() {
            if std::fs::create_dir_all(&dir).is_err() {
                cache.dir = None;
            } else {
                cache.load(&dir);
            }
        }
        cache
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the cache is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Total bytes of stored bodies.
    pub fn total_bytes(&self) -> u64 {
        self.total
    }

    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn body_path(&self, id: u64) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join(format!("{id}.body")))
    }

    fn read_body(&self, e: &Entry) -> Option<Vec<u8>> {
        if let Some(b) = &e.body {
            return Some(b.clone());
        }
        let bytes = std::fs::read(self.body_path(e.id)?).ok()?;
        (bytes.len() as u64 == e.size).then_some(bytes)
    }

    fn matches_vary(e: &Entry, request_headers: &Headers) -> bool {
        e.vary
            .iter()
            .all(|(name, value)| normalized(request_headers, name) == *value)
    }

    /// Look up `key` for a `GET` with `request_headers` at `now`.
    pub fn lookup(&mut self, key: &CacheKey, request_headers: &Headers, now: u64) -> Lookup {
        let req_cc = parse_cache_control(request_headers);
        let pragma_no_cache = request_headers
            .get_all("pragma")
            .any(|p| p.to_ascii_lowercase().contains("no-cache"));
        let Some(e) = self.entries.get(key) else {
            return Lookup::Miss;
        };
        if !Self::matches_vary(e, request_headers) {
            return Lookup::Miss;
        }
        let cc = parse_cache_control(&e.headers);
        let lifetime = freshness_lifetime(e.status, &e.headers, e.response_time);
        let age = current_age(&e.headers, e.request_time, e.response_time, now);
        let fresh = lifetime > age
            && !cc.no_cache
            && !req_cc.no_cache
            && !pragma_no_cache
            && req_cc.max_age.is_none_or(|m| age <= m);
        if fresh {
            let Some(body) = self.read_body(e) else {
                self.remove(key);
                return Lookup::Miss;
            };
            let response = CachedResponse {
                status: e.status,
                headers: e.headers.clone(),
                body,
            };
            let t = self.tick();
            if let Some(e) = self.entries.get_mut(key) {
                e.used = t;
            }
            return Lookup::Fresh(response);
        }
        let mut conditional = Vec::new();
        if let Some(etag) = e.headers.get("etag") {
            conditional.push(("If-None-Match".to_owned(), etag.to_owned()));
        }
        if let Some(lm) = e.headers.get("last-modified") {
            conditional.push(("If-Modified-Since".to_owned(), lm.to_owned()));
        }
        if conditional.is_empty() {
            return Lookup::Miss;
        }
        Lookup::Stale(conditional)
    }

    /// Store a response to a `GET` if it is storable; returns whether it was stored. An
    /// existing entry for `key` is replaced (or removed when the new response is not
    /// storable, RFC 9111 §4.4 does not require it but a newer response supersedes it).
    #[allow(clippy::too_many_arguments)]
    pub fn store(
        &mut self,
        key: &CacheKey,
        request_headers: &Headers,
        request_time: u64,
        response_time: u64,
        status: u16,
        headers: &Headers,
        body: &[u8],
    ) -> bool {
        self.remove(key);
        if !is_storable(status, request_headers, headers, response_time) {
            return false;
        }
        let size = body.len() as u64;
        if size > self.config.max_entry_bytes || size > self.config.max_bytes {
            return false;
        }
        let Some(names) = vary_names(headers) else {
            return false;
        };
        let vary = names
            .into_iter()
            .map(|n| {
                let v = normalized(request_headers, &n);
                (n, v)
            })
            .collect();
        let id = self.next_id;
        self.next_id += 1;
        let mut in_memory = None;
        match self.body_path(id) {
            Some(path) => {
                if std::fs::write(&path, body).is_err() {
                    let _ = std::fs::remove_file(&path);
                    return false;
                }
            }
            None => in_memory = Some(body.to_vec()),
        }
        let used = self.tick();
        self.entries.insert(
            key.clone(),
            Entry {
                id,
                status,
                headers: storable_headers(headers),
                vary,
                request_time,
                response_time,
                stored: response_time,
                size,
                used,
                body: in_memory,
            },
        );
        self.total += size;
        self.dirty = true;
        self.evict();
        self.entries.contains_key(key)
    }

    /// Apply a `304 Not Modified` to the stored entry (RFC 9111 §4.3.4) and return the
    /// refreshed response, or `None` if nothing (matching) is stored.
    pub fn freshen(
        &mut self,
        key: &CacheKey,
        request_headers: &Headers,
        request_time: u64,
        response_time: u64,
        headers_304: &Headers,
    ) -> Option<CachedResponse> {
        let e = self.entries.get(key)?;
        if !Self::matches_vary(e, request_headers) {
            return None;
        }
        let Some(body) = self.read_body(e) else {
            self.remove(key);
            return None;
        };
        let t = self.tick();
        let e = self.entries.get_mut(key)?;
        let mut merged = Headers::new();
        let replaced = |n: &str| {
            !NOT_UPDATED.iter().any(|x| x.eq_ignore_ascii_case(n))
                && !NOT_STORED.iter().any(|x| x.eq_ignore_ascii_case(n))
                && headers_304.contains(n)
        };
        for (n, v) in e.headers.iter() {
            if !replaced(n) {
                merged.push_unchecked(n.to_owned(), v.to_owned());
            }
        }
        for (n, v) in headers_304.iter() {
            if replaced(n) && merged.len() < MAX_STORED_HEADERS {
                merged.push_unchecked(n.to_owned(), v.to_owned());
            }
        }
        e.headers = merged;
        e.request_time = request_time;
        e.response_time = response_time;
        e.used = t;
        let response = CachedResponse {
            status: e.status,
            headers: e.headers.clone(),
            body,
        };
        self.dirty = true;
        if parse_cache_control(&response.headers).no_store {
            self.remove(key);
        }
        Some(response)
    }

    /// Remove the entry for `key` (e.g. after an unsafe request to that URL, RFC 9111 §4.4).
    pub fn remove(&mut self, key: &CacheKey) {
        if let Some(e) = self.entries.remove(key) {
            self.total = self.total.saturating_sub(e.size);
            if let Some(p) = self.body_path(e.id) {
                let _ = std::fs::remove_file(p);
            }
            self.dirty = true;
        }
    }

    /// Remove entries stored at or after `since` (0 = everything).
    pub fn clear_since(&mut self, since: u64) {
        let keys: Vec<CacheKey> = self
            .entries
            .iter()
            .filter(|(_, e)| e.stored >= since)
            .map(|(k, _)| k.clone())
            .collect();
        for k in keys {
            self.remove(&k);
        }
    }

    fn evict(&mut self) {
        while self.total > self.config.max_bytes || self.entries.len() > self.config.max_entries {
            let Some(k) = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.remove(&k);
        }
    }

    /// [`flush`](Self::flush), at most once per [`FLUSH_INTERVAL`].
    pub fn flush_if_due(&mut self) {
        if self
            .last_flush
            .is_none_or(|t| t.elapsed() >= FLUSH_INTERVAL)
        {
            self.flush();
        }
    }

    /// Write the index if anything changed (atomically: temporary file, then rename).
    pub fn flush(&mut self) {
        self.last_flush = Some(std::time::Instant::now());
        let Some(dir) = self.dir.clone() else {
            self.dirty = false;
            return;
        };
        if !self.dirty {
            return;
        }
        let mut out = Vec::new();
        out.extend_from_slice(INDEX_MAGIC);
        put_u64(&mut out, self.next_id);
        put_u64(&mut out, self.entries.len() as u64);
        let mut list: Vec<(&CacheKey, &Entry)> = self.entries.iter().collect();
        list.sort_by_key(|(_, e)| e.used);
        for (k, e) in list {
            put_str(&mut out, &k.partition);
            put_str(&mut out, &k.url);
            put_u64(&mut out, e.id);
            put_u64(&mut out, u64::from(e.status));
            put_u64(&mut out, e.request_time);
            put_u64(&mut out, e.response_time);
            put_u64(&mut out, e.stored);
            put_u64(&mut out, e.size);
            put_u64(&mut out, e.headers.len() as u64);
            for (n, v) in e.headers.iter() {
                put_str(&mut out, n);
                put_str(&mut out, v);
            }
            put_u64(&mut out, e.vary.len() as u64);
            for (n, v) in &e.vary {
                put_str(&mut out, n);
                match v {
                    Some(v) => {
                        out.push(1);
                        put_str(&mut out, v);
                    }
                    None => out.push(0),
                }
            }
        }
        let tmp = dir.join("index.tmp");
        if std::fs::write(&tmp, &out).is_ok() && std::fs::rename(&tmp, dir.join("index")).is_ok() {
            self.dirty = false;
        }
    }

    fn load(&mut self, dir: &Path) {
        let index = dir.join("index");
        let ok = std::fs::metadata(&index).is_ok_and(|m| m.len() <= MAX_INDEX_BYTES);
        let bytes = if ok {
            std::fs::read(&index).unwrap_or_default()
        } else {
            Vec::new()
        };
        if let Some((next_id, entries)) = parse_index(&bytes) {
            self.next_id = next_id;
            for (key, mut e) in entries {
                let size_ok = self
                    .body_path(e.id)
                    .and_then(|p| std::fs::metadata(p).ok())
                    .is_some_and(|m| m.len() == e.size);
                if !size_ok || self.entries.contains_key(&key) {
                    continue;
                }
                e.used = self.tick();
                self.total += e.size;
                self.entries.insert(key, e);
            }
        }
        // Remove body files no entry refers to.
        if let Ok(read) = std::fs::read_dir(dir) {
            let live: std::collections::HashSet<u64> =
                self.entries.values().map(|e| e.id).collect();
            for f in read.flatten() {
                let name = f.file_name();
                let Some(name) = name.to_str() else { continue };
                if let Some(id) = name
                    .strip_suffix(".body")
                    .and_then(|s| s.parse::<u64>().ok())
                {
                    if !live.contains(&id) {
                        let _ = std::fs::remove_file(f.path());
                    }
                    if id >= self.next_id {
                        self.next_id = id + 1;
                    }
                }
            }
        }
        self.evict();
    }
}

impl Drop for HttpCache {
    fn drop(&mut self) {
        self.flush();
    }
}

fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    put_u64(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

struct IndexReader<'a> {
    b: &'a [u8],
}

impl IndexReader<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        if n > self.b.len() {
            return None;
        }
        let (h, t) = self.b.split_at(n);
        self.b = t;
        Some(h)
    }
    fn u64(&mut self) -> Option<u64> {
        let b = self.take(8)?;
        Some(u64::from_le_bytes(b.try_into().ok()?))
    }
    fn count(&mut self, max: usize) -> Option<usize> {
        let n = usize::try_from(self.u64()?).ok()?;
        (n <= max).then_some(n)
    }
    fn string(&mut self) -> Option<String> {
        let n = self.count(1 << 20)?;
        String::from_utf8(self.take(n)?.to_vec()).ok()
    }
}

fn parse_index(bytes: &[u8]) -> Option<(u64, Vec<(CacheKey, Entry)>)> {
    let mut r = IndexReader { b: bytes };
    if r.take(INDEX_MAGIC.len())? != INDEX_MAGIC {
        return None;
    }
    let next_id = r.u64()?;
    let n = r.count(MAX_ENTRIES)?;
    let mut out = Vec::new();
    for _ in 0..n {
        let key = CacheKey {
            partition: r.string()?,
            url: r.string()?,
        };
        let id = r.u64()?;
        let status = u16::try_from(r.u64()?).ok()?;
        let request_time = r.u64()?;
        let response_time = r.u64()?;
        let stored = r.u64()?;
        let size = r.u64()?;
        let mut headers = Headers::new();
        for _ in 0..r.count(MAX_STORED_HEADERS)? {
            let name = r.string()?;
            let value = r.string()?;
            headers.push(&name, &value).ok()?;
        }
        let mut vary = Vec::new();
        for _ in 0..r.count(32)? {
            let name = r.string()?;
            let value = match r.take(1)?.first()? {
                0 => None,
                1 => Some(r.string()?),
                _ => return None,
            };
            vary.push((name, value));
        }
        out.push((
            key,
            Entry {
                id,
                status,
                headers,
                vary,
                request_time,
                response_time,
                stored,
                size,
                used: 0,
                body: None,
            },
        ));
    }
    r.b.is_empty().then_some((next_id, out))
}

/// Fuzz body of `cache_headers`: header bytes → directive parsing, freshness, age,
/// storability, conditional lookup and the index parser never panic, and results stay
/// within their bounds.
#[doc(hidden)]
pub fn fuzz_cache_headers(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let mut headers = Headers::new();
    let mut request = Headers::new();
    for (i, line) in text.split('\n').take(64).enumerate() {
        if let Some((n, v)) = line.split_once(':') {
            let target = if i % 3 == 2 {
                &mut request
            } else {
                &mut headers
            };
            let _ = target.push(n.trim(), v);
        }
    }
    let now = 1_700_000_000u64;
    let status = data.first().map_or(200, |b| 200 + u16::from(*b % 4) * 100);
    let cc = parse_cache_control(&headers);
    let lifetime = freshness_lifetime(status, &headers, now);
    if cc.max_age.is_none() && !headers.contains("expires") {
        assert!(lifetime <= MAX_HEURISTIC);
    }
    let _ = current_age(&headers, now.saturating_sub(5), now, now + 10);
    let storable = is_storable(status, &request, &headers, now);
    if cc.no_store {
        assert!(!storable);
    }
    let mut cache = HttpCache::new(CacheConfig::default(), None);
    let key = CacheKey {
        partition: "https://a.test".into(),
        url: "https://a.test/".into(),
    };
    let stored = cache.store(&key, &request, now, now, status, &headers, data);
    assert_eq!(
        stored,
        storable && (data.len() as u64) <= CacheConfig::default().max_entry_bytes
    );
    match cache.lookup(&key, &request, now) {
        Lookup::Fresh(r) => {
            assert!(stored);
            assert_eq!(r.body, data);
        }
        Lookup::Stale(c) => assert!(stored && !c.is_empty()),
        Lookup::Miss => {}
    }
    let _ = cache.freshen(&key, &request, now, now + 1, &headers);
    let _ = parse_index(data);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(pairs: &[(&str, &str)]) -> Headers {
        let mut out = Headers::new();
        for (n, v) in pairs {
            out.push(n, v).unwrap();
        }
        out
    }

    #[test]
    fn cache_control_parsing() {
        let cc = parse_cache_control(&h(&[
            ("Cache-Control", "public, MAX-AGE=60, max-age=5"),
            ("cache-control", "no-cache=\"a,b\", must-revalidate"),
        ]));
        assert_eq!(cc.max_age, Some(60));
        assert!(cc.public && cc.no_cache && cc.must_revalidate && !cc.no_store);
        assert_eq!(
            parse_cache_control(&h(&[("Cache-Control", "max-age=abc")])).max_age,
            Some(0)
        );
        assert_eq!(
            parse_cache_control(&h(&[("Cache-Control", "max-age=\"30\"")])).max_age,
            Some(30)
        );
    }

    #[test]
    fn freshness_sources() {
        let t = 1_000_000_000;
        let date = "Sun, 09 Sep 2001 01:46:40 GMT"; // t
        assert_eq!(parse_http_date(date), Some(t));
        assert_eq!(
            freshness_lifetime(
                200,
                &h(&[("Cache-Control", "max-age=100"), ("Expires", "0")]),
                t
            ),
            100
        );
        assert_eq!(
            freshness_lifetime(
                200,
                &h(&[("Date", date), ("Expires", "Sun, 09 Sep 2001 01:47:40 GMT")]),
                t
            ),
            60
        );
        assert_eq!(freshness_lifetime(200, &h(&[("Expires", "0")]), t), 0);
        // Heuristic: 10% of 10 days = 1 day (the cap); of 1000 s = 100 s.
        assert_eq!(
            freshness_lifetime(
                200,
                &h(&[
                    ("Date", date),
                    ("Last-Modified", "Sun, 09 Sep 2001 01:30:00 GMT")
                ]),
                t
            ),
            100
        );
        assert_eq!(
            freshness_lifetime(
                200,
                &h(&[
                    ("Date", date),
                    ("Last-Modified", "Thu, 30 Aug 2001 01:46:40 GMT")
                ]),
                t
            ),
            MAX_HEURISTIC
        );
        // No heuristic for a 302.
        assert_eq!(
            freshness_lifetime(
                302,
                &h(&[
                    ("Date", date),
                    ("Last-Modified", "Thu, 30 Aug 2001 01:46:40 GMT")
                ]),
                t
            ),
            0
        );
    }

    #[test]
    fn age_calculation() {
        let hd = h(&[("Age", "10")]);
        // Response took 2 s; resident 5 s.
        assert_eq!(current_age(&hd, 100, 102, 107), 10 + 2 + 5);
        assert_eq!(current_age(&Headers::new(), 100, 100, 100), 0);
    }

    #[test]
    fn storability() {
        let req = Headers::new();
        assert!(is_storable(
            200,
            &req,
            &h(&[("Cache-Control", "max-age=1")]),
            0
        ));
        assert!(!is_storable(
            200,
            &req,
            &h(&[("Cache-Control", "max-age=1, no-store")]),
            0
        ));
        assert!(!is_storable(
            200,
            &req,
            &h(&[("Cache-Control", "max-age=1"), ("Vary", "*")]),
            0
        ));
        assert!(!is_storable(200, &req, &Headers::new(), 0));
        assert!(is_storable(200, &req, &h(&[("ETag", "\"x\"")]), 0));
        assert!(!is_storable(302, &req, &h(&[("ETag", "\"x\"")]), 0));
        assert!(is_storable(
            302,
            &req,
            &h(&[("Cache-Control", "max-age=9")]),
            0
        ));
        assert!(!is_storable(
            206,
            &req,
            &h(&[("Cache-Control", "max-age=9")]),
            0
        ));
        let no_store_req = h(&[("Cache-Control", "no-store")]);
        assert!(!is_storable(
            200,
            &no_store_req,
            &h(&[("Cache-Control", "max-age=1")]),
            0
        ));
    }

    #[test]
    fn index_round_trip_and_garbage() {
        let dir = std::env::temp_dir().join(format!("resincore-cache-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let key = CacheKey {
            partition: "https://a.test".into(),
            url: "https://a.test/x".into(),
        };
        {
            let mut c = HttpCache::new(CacheConfig::default(), Some(dir.clone()));
            let req = h(&[("Accept-Language", "th")]);
            let resp = h(&[
                ("Cache-Control", "max-age=100"),
                ("Vary", "accept-language"),
            ]);
            assert!(c.store(&key, &req, 10, 10, 200, &resp, b"body"));
            c.flush();
        }
        // A stray body file is removed on load.
        std::fs::write(dir.join("999.body"), b"x").unwrap();
        let mut c = HttpCache::new(CacheConfig::default(), Some(dir.clone()));
        assert_eq!(c.len(), 1);
        assert!(!dir.join("999.body").exists());
        let hit = c.lookup(&key, &h(&[("accept-language", "th")]), 20);
        assert!(matches!(hit, Lookup::Fresh(ref r) if r.body == b"body"));
        assert_eq!(
            c.lookup(&key, &h(&[("accept-language", "en")]), 20),
            Lookup::Miss
        );
        drop(c);
        std::fs::write(dir.join("index"), b"PTNCACH1garbage").unwrap();
        assert_eq!(
            HttpCache::new(CacheConfig::default(), Some(dir.clone())).len(),
            0
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
