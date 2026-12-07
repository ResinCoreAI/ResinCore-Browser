//! HTTP cache storage (design §11.3): an index table plus one body file per entry, in the
//! cache directory (not the profile).
//!
//! Storage only: the caller (`resincore-net`) builds the cache key (top-level-site partition,
//! method, URL), decides what is cacheable and fresh, and picks the headers to keep. This
//! store keeps the entries within a byte budget, evicting the least recently used.
//!
//! Layout: `<cache dir>/index.log` (table `cache`) and `<cache dir>/bodies/<id>` (16 hex
//! digits). A body is written to `<id>.tmp` and renamed before its index record is appended,
//! and the index record holds the body's length and CRC-32, so a body lost or damaged in a
//! crash reads as a miss (and its entry is dropped) rather than as wrong content. Removing an
//! entry deletes the index record first and the file second; a file left behind by a crash is
//! deleted by [`CacheStore::gc`].

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::codec::{Reader, Writer};
use crate::crc32::crc32;
use crate::log::{FRAME_OVERHEAD, LogOptions, MAX_PAYLOAD};
use crate::table::{Op, Schema, Table, TableReport, TableStats};
use crate::{MAX_URL_BYTES, StoreError};

/// Longest cache key (partition + method + URL).
pub const MAX_KEY_BYTES: usize = MAX_URL_BYTES + 2048;
/// Most headers (response headers plus `Vary` values) per entry.
pub const MAX_HEADERS: usize = 256;
/// Longest header name.
pub const MAX_HEADER_NAME_BYTES: usize = 256;
/// Longest header value.
pub const MAX_HEADER_VALUE_BYTES: usize = 16 * 1024;
/// Largest total of header names and values per entry.
pub const MAX_HEADER_TOTAL_BYTES: usize = 256 * 1024;
/// Most entries.
pub const MAX_ENTRIES: usize = 100_000;
/// Default budget for all bodies (design §11.3: 256 MiB).
pub const DEFAULT_MAX_TOTAL_BYTES: u64 = 256 << 20;

const _: () = assert!(
    FRAME_OVERHEAD + 4 + MAX_KEY_BYTES + 2 + 8 * MAX_HEADERS + MAX_HEADER_TOTAL_BYTES + 64
        <= MAX_PAYLOAD
);

/// Options of the cache store.
#[derive(Clone, Copy, Debug)]
pub struct CacheOptions {
    /// Index file options.
    pub log: LogOptions,
    /// Budget for all bodies; inserting past it evicts least recently used entries.
    pub max_total_bytes: u64,
    /// Largest single body (bigger responses are not cached).
    pub max_body_bytes: u64,
}

impl Default for CacheOptions {
    fn default() -> Self {
        CacheOptions {
            log: LogOptions::default(),
            max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
            max_body_bytes: DEFAULT_MAX_TOTAL_BYTES / 8,
        }
    }
}

/// What the caller stores with a body.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CacheMeta {
    /// Cache key (the caller's format).
    pub key: String,
    /// Response status.
    pub status: u16,
    /// Response headers to keep, in order.
    pub headers: Vec<(String, String)>,
    /// Request header values named by the response's `Vary`, for matching later requests.
    pub vary: Vec<(String, String)>,
    /// When the request was sent, Unix ms (RFC 9111 age calculation).
    pub request_time_ms: i64,
    /// When the response arrived, Unix ms.
    pub response_time_ms: i64,
}

/// An index entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheEntry {
    /// What the caller stored.
    pub meta: CacheMeta,
    /// Body length.
    pub body_len: u64,
    /// Last use (insert, [`CacheStore::touch`]), Unix ms: the LRU order.
    pub last_used_ms: i64,
    body_id: u64,
    body_crc: u32,
}

/// Schema of the `cache` table.
#[derive(Debug)]
pub struct CacheSchema;

fn encode_headers(h: &[(String, String)], w: &mut Writer) -> Result<(), StoreError> {
    let n = u32::try_from(h.len()).map_err(|_| StoreError::ValueTooLarge("headers"))?;
    w.u32(n);
    for (name, value) in h {
        w.str(name, MAX_HEADER_NAME_BYTES, "header name")?;
        w.str(value, MAX_HEADER_VALUE_BYTES, "header value")?;
    }
    Ok(())
}

fn decode_headers(r: &mut Reader<'_>) -> Result<Vec<(String, String)>, StoreError> {
    let n = r.count(MAX_HEADERS, 8)?;
    let mut v = Vec::with_capacity(n);
    for _ in 0..n {
        v.push((
            r.str(MAX_HEADER_NAME_BYTES)?,
            r.str(MAX_HEADER_VALUE_BYTES)?,
        ));
    }
    Ok(v)
}

fn check_headers(m: &CacheMeta) -> Result<(), StoreError> {
    if m.headers.len() + m.vary.len() > MAX_HEADERS {
        return Err(StoreError::ValueTooLarge("header count"));
    }
    let total: usize = m
        .headers
        .iter()
        .chain(&m.vary)
        .map(|(n, v)| n.len() + v.len())
        .sum();
    if total > MAX_HEADER_TOTAL_BYTES {
        return Err(StoreError::ValueTooLarge("header bytes"));
    }
    Ok(())
}

impl Schema for CacheSchema {
    const TAG: [u8; 4] = *b"hcix";
    const MAX_ENTRIES: usize = MAX_ENTRIES;
    type Key = String;
    type Value = CacheEntry;

    fn encode_key(k: &String, w: &mut Writer) -> Result<(), StoreError> {
        w.str(k, MAX_KEY_BYTES, "cache key")
    }
    fn decode_key(r: &mut Reader<'_>) -> Result<String, StoreError> {
        r.str(MAX_KEY_BYTES)
    }
    fn encode_value(v: &CacheEntry, w: &mut Writer) -> Result<(), StoreError> {
        check_headers(&v.meta)?;
        w.u16(v.meta.status);
        encode_headers(&v.meta.headers, w)?;
        encode_headers(&v.meta.vary, w)?;
        w.i64(v.meta.request_time_ms);
        w.i64(v.meta.response_time_ms);
        w.i64(v.last_used_ms);
        w.u64(v.body_id);
        w.u64(v.body_len);
        w.u32(v.body_crc);
        Ok(())
    }
    fn decode_value(r: &mut Reader<'_>) -> Result<CacheEntry, StoreError> {
        let status = r.u16()?;
        let headers = decode_headers(r)?;
        let vary = decode_headers(r)?;
        let e = CacheEntry {
            meta: CacheMeta {
                key: String::new(),
                status,
                headers,
                vary,
                request_time_ms: r.i64()?,
                response_time_ms: r.i64()?,
            },
            last_used_ms: r.i64()?,
            body_id: r.u64()?,
            body_len: r.u64()?,
            body_crc: r.u32()?,
        };
        // Accept exactly what encoding accepts.
        check_headers(&e.meta).map_err(|_| StoreError::Malformed("headers over their caps"))?;
        Ok(e)
    }
}

/// The HTTP cache store.
#[derive(Debug)]
pub struct CacheStore {
    table: Table<CacheSchema>,
    bodies: PathBuf,
    opts: CacheOptions,
    total: u64,
    next_id: u64,
}

fn body_name(id: u64) -> String {
    format!("{id:016x}")
}

fn parse_body_name(name: &str) -> Option<u64> {
    if name.len() == 16 && name.bytes().all(|b| b.is_ascii_hexdigit()) {
        u64::from_str_radix(name, 16).ok()
    } else {
        None
    }
}

fn remove_quiet(path: &Path) -> Result<(), StoreError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

impl CacheStore {
    /// Opens the cache in `dir` (created if missing). Only reads the index.
    pub fn open(dir: &Path, opts: CacheOptions) -> Result<(CacheStore, TableReport), StoreError> {
        let bodies = dir.join("bodies");
        std::fs::create_dir_all(&bodies)?;
        let (table, report) = Table::<CacheSchema>::open(&dir.join("index.log"), opts.log)?;
        let total = table
            .iter()
            .fold(0u64, |t, (_, e)| t.saturating_add(e.body_len));
        let next_id = table
            .iter()
            .map(|(_, e)| e.body_id)
            .max()
            .map_or(1, |m| m.saturating_add(1));
        Ok((
            CacheStore {
                table,
                bodies,
                opts,
                total,
                next_id,
            },
            report,
        ))
    }

    fn body_path(&self, id: u64) -> PathBuf {
        self.bodies.join(body_name(id))
    }

    /// The entry for `key` (without reading the body).
    pub fn get(&self, key: &str) -> Option<CacheEntry> {
        self.table.get(&key.to_owned()).map(|e| {
            let mut e = e.clone();
            e.meta.key = key.to_owned();
            e
        })
    }

    /// Reads the body of `key`. `Ok(None)` if there is no entry, or if the body file is missing
    /// or does not match its recorded length and checksum (the entry is then dropped).
    pub fn read_body(&mut self, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
        let Some(e) = self.table.get(&key.to_owned()) else {
            return Ok(None);
        };
        let (id, len, crc) = (e.body_id, e.body_len, e.body_crc);
        if len > self.opts.max_body_bytes {
            // A damaged index entry: never size a buffer from it.
            self.remove(key)?;
            return Ok(None);
        }
        let data = match std::fs::File::open(self.body_path(id)) {
            Ok(f) => {
                let mut data = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
                f.take(len.saturating_add(1)).read_to_end(&mut data)?;
                Some(data)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        match data {
            Some(d) if d.len() as u64 == len && crc32(&d) == crc => Ok(Some(d)),
            _ => {
                self.remove(key)?;
                Ok(None)
            }
        }
    }

    /// Stores (or replaces) an entry and its body, then evicts least recently used entries
    /// until the bodies fit the budget. A body over [`CacheOptions::max_body_bytes`] is refused
    /// with [`StoreError::ValueTooLarge`].
    pub fn insert(&mut self, meta: CacheMeta, body: &[u8], now_ms: i64) -> Result<(), StoreError> {
        let len = body.len() as u64;
        if len > self.opts.max_body_bytes || len > self.opts.max_total_bytes {
            return Err(StoreError::ValueTooLarge("cache body"));
        }
        if meta.key.len() > MAX_KEY_BYTES {
            return Err(StoreError::ValueTooLarge("cache key"));
        }
        check_headers(&meta)?;
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let path = self.body_path(id);
        let tmp = self.bodies.join(format!("{}.tmp", body_name(id)));
        let written = (|| -> std::io::Result<()> {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(body)?;
            drop(f);
            std::fs::rename(&tmp, &path)
        })();
        if let Err(e) = written {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
        let key = meta.key.clone();
        let old = self.table.get(&key).map(|e| (e.body_id, e.body_len));
        let entry = CacheEntry {
            meta: CacheMeta {
                key: String::new(),
                ..meta
            },
            body_len: len,
            last_used_ms: now_ms,
            body_id: id,
            body_crc: crc32(body),
        };
        if old.is_none() && self.table.len() >= MAX_ENTRIES {
            self.evict(1)?;
        }
        if let Err(e) = self.table.put(key, entry) {
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
        self.total = self.total.saturating_add(len);
        if let Some((old_id, old_len)) = old {
            self.total = self.total.saturating_sub(old_len);
            remove_quiet(&self.body_path(old_id))?;
        }
        self.evict(0)
    }

    /// Evicts least recently used entries until at least `min_count` are gone and the bodies
    /// fit the budget.
    fn evict(&mut self, min_count: usize) -> Result<(), StoreError> {
        let limit = self.opts.max_total_bytes;
        if min_count == 0 && self.total <= limit {
            return Ok(());
        }
        let mut order: Vec<(i64, u64, String, u64)> = self
            .table
            .iter()
            .map(|(k, e)| (e.last_used_ms, e.body_id, k.clone(), e.body_len))
            .collect();
        order.sort();
        let mut total = self.total;
        let mut doomed = Vec::new();
        for (i, (_, id, key, len)) in order.into_iter().enumerate() {
            if i >= min_count && total <= limit {
                break;
            }
            total = total.saturating_sub(len);
            doomed.push((key, id));
        }
        if doomed.is_empty() {
            return Ok(());
        }
        self.table
            .write(doomed.iter().map(|(k, _)| Op::Delete(k.clone())).collect())?;
        self.total = total;
        for (_, id) in doomed {
            remove_quiet(&self.body_path(id))?;
        }
        Ok(())
    }

    /// Marks `key` as used at `now_ms` (moves it to the back of the eviction order).
    pub fn touch(&mut self, key: &str, now_ms: i64) -> Result<bool, StoreError> {
        let k = key.to_owned();
        let Some(e) = self.table.get(&k) else {
            return Ok(false);
        };
        if e.last_used_ms >= now_ms {
            return Ok(true);
        }
        let mut e = e.clone();
        e.last_used_ms = now_ms;
        self.table.put(k, e)?;
        Ok(true)
    }

    /// Replaces the stored headers of an entry (a 304 response updated them).
    pub fn update_meta(&mut self, meta: CacheMeta) -> Result<bool, StoreError> {
        check_headers(&meta)?;
        let k = meta.key.clone();
        let Some(e) = self.table.get(&k) else {
            return Ok(false);
        };
        let mut e = e.clone();
        e.meta = CacheMeta {
            key: String::new(),
            ..meta
        };
        self.table.put(k, e)?;
        Ok(true)
    }

    /// Removes one entry and its body.
    pub fn remove(&mut self, key: &str) -> Result<bool, StoreError> {
        let k = key.to_owned();
        let Some((id, len)) = self.table.get(&k).map(|e| (e.body_id, e.body_len)) else {
            return Ok(false);
        };
        self.table.delete(&k)?;
        self.total = self.total.saturating_sub(len);
        remove_quiet(&self.body_path(id))?;
        Ok(true)
    }

    /// Removes entries whose response arrived in `[from_ms, to_ms)` (`ClearData` with a time
    /// range).
    pub fn remove_stored_between(&mut self, from_ms: i64, to_ms: i64) -> Result<usize, StoreError> {
        let doomed: Vec<String> = self
            .table
            .iter()
            .filter(|(_, e)| e.meta.response_time_ms >= from_ms && e.meta.response_time_ms < to_ms)
            .map(|(k, _)| k.clone())
            .collect();
        for k in &doomed {
            self.remove(k)?;
        }
        Ok(doomed.len())
    }

    /// Removes every entry and body file.
    pub fn clear(&mut self) -> Result<(), StoreError> {
        self.table.clear()?;
        self.total = 0;
        self.gc()?;
        Ok(())
    }

    /// Deletes body files no entry refers to (left by a crash) and stray temporary files.
    /// Returns how many files were deleted. Only files named like bodies are touched.
    pub fn gc(&mut self) -> Result<usize, StoreError> {
        let live: std::collections::HashSet<u64> =
            self.table.iter().map(|(_, e)| e.body_id).collect();
        let mut removed = 0;
        for item in std::fs::read_dir(&self.bodies)? {
            let item = item?;
            let name = item.file_name();
            let Some(name) = name.to_str() else { continue };
            let stray = match name.strip_suffix(".tmp") {
                Some(stem) => parse_body_name(stem).is_some(),
                None => parse_body_name(name).is_some_and(|id| !live.contains(&id)),
            };
            if stray {
                remove_quiet(&item.path())?;
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// Total bytes of all bodies.
    pub fn total_bytes(&self) -> u64 {
        self.total
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.table.len()
    }

    /// True if empty.
    pub fn is_empty(&self) -> bool {
        self.table.is_empty()
    }

    /// Index size counters.
    pub fn stats(&self) -> TableStats {
        self.table.stats()
    }

    /// Forces unsynced index data to disk.
    pub fn sync(&mut self) -> Result<(), StoreError> {
        self.table.sync()
    }
}
