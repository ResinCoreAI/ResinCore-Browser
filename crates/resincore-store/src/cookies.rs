//! Table `cookies` (design §10, §11.2). The network process owns it; this store only keeps
//! the cookies it is given. The API mirrors `resincore-net`'s `NetStore` (§4.5): load everything
//! once, then save batches of changes.
//!
//! The key is (partition, domain, path, name), the identity of a cookie in RFC 6265bis plus
//! the top-level-site partition of design §11.2 (empty for unpartitioned cookies).

use std::path::Path;

use crate::StoreError;
use crate::codec::{Reader, Writer};
use crate::log::{FRAME_OVERHEAD, LogOptions, MAX_PAYLOAD};
use crate::table::{Op, Schema, Table, TableReport, TableStats};

/// Longest cookie name plus value (design §11.2: 4 KiB per cookie).
pub const MAX_NAME_VALUE_BYTES: usize = 4096;
/// Longest domain.
pub const MAX_DOMAIN_BYTES: usize = 1024;
/// Longest path.
pub const MAX_PATH_BYTES: usize = 4096;
/// Longest partition key (a serialized top-level site).
pub const MAX_PARTITION_BYTES: usize = 1024;
/// Most cookies stored. The network caps at 3,000 (design §11.2); this is the storage limit
/// above it.
pub const MAX_ENTRIES: usize = 4096;

/// The `SameSite` attribute.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SameSite {
    /// Not given (treated as `Lax` by the network).
    Unspecified,
    /// `None`.
    None,
    /// `Lax`.
    Lax,
    /// `Strict`.
    Strict,
}

/// A stored cookie.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredCookie {
    /// Top-level site partition, empty when unpartitioned.
    pub partition: String,
    /// Cookie name.
    pub name: String,
    /// Cookie value.
    pub value: String,
    /// Domain (without a leading dot).
    pub domain: String,
    /// Path.
    pub path: String,
    /// True if the cookie had no `Domain` attribute (host-only).
    pub host_only: bool,
    /// `Secure`.
    pub secure: bool,
    /// `HttpOnly`.
    pub http_only: bool,
    /// `SameSite`.
    pub same_site: SameSite,
    /// Creation time, Unix ms.
    pub creation_ms: i64,
    /// Last access time, Unix ms.
    pub last_access_ms: i64,
    /// Expiry, Unix ms; `None` for a session cookie.
    pub expires_ms: Option<i64>,
}

/// The identity of a cookie.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CookieKey {
    /// Partition, empty when unpartitioned.
    pub partition: String,
    /// Domain.
    pub domain: String,
    /// Path.
    pub path: String,
    /// Name.
    pub name: String,
}

impl StoredCookie {
    /// This cookie's key.
    pub fn key(&self) -> CookieKey {
        CookieKey {
            partition: self.partition.clone(),
            domain: self.domain.clone(),
            path: self.path.clone(),
            name: self.name.clone(),
        }
    }
}

/// One change saved by the network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CookieChange {
    /// Insert or replace the cookie with this key.
    Upsert(StoredCookie),
    /// Remove the cookie with this key.
    Remove(CookieKey),
}

/// Stored part of a cookie (the rest is in the key).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CookieValue {
    value: String,
    host_only: bool,
    secure: bool,
    http_only: bool,
    same_site: SameSite,
    creation_ms: i64,
    last_access_ms: i64,
    expires_ms: Option<i64>,
}

/// Schema of the `cookies` table.
#[derive(Debug)]
pub struct CookieSchema;

const _: () = assert!(
    FRAME_OVERHEAD
        + 16
        + MAX_PARTITION_BYTES
        + MAX_DOMAIN_BYTES
        + MAX_PATH_BYTES
        + 2 * MAX_NAME_VALUE_BYTES
        + 64
        <= MAX_PAYLOAD
);

impl Schema for CookieSchema {
    const TAG: [u8; 4] = *b"cook";
    const MAX_ENTRIES: usize = MAX_ENTRIES;
    type Key = CookieKey;
    type Value = CookieValue;

    fn encode_key(k: &CookieKey, w: &mut Writer) -> Result<(), StoreError> {
        w.str(&k.partition, MAX_PARTITION_BYTES, "cookie partition")?;
        w.str(&k.domain, MAX_DOMAIN_BYTES, "cookie domain")?;
        w.str(&k.path, MAX_PATH_BYTES, "cookie path")?;
        w.str(&k.name, MAX_NAME_VALUE_BYTES, "cookie name")
    }
    fn decode_key(r: &mut Reader<'_>) -> Result<CookieKey, StoreError> {
        Ok(CookieKey {
            partition: r.str(MAX_PARTITION_BYTES)?,
            domain: r.str(MAX_DOMAIN_BYTES)?,
            path: r.str(MAX_PATH_BYTES)?,
            name: r.str(MAX_NAME_VALUE_BYTES)?,
        })
    }
    fn encode_value(v: &CookieValue, w: &mut Writer) -> Result<(), StoreError> {
        w.str(&v.value, MAX_NAME_VALUE_BYTES, "cookie value")?;
        let flags = u8::from(v.host_only) | u8::from(v.secure) << 1 | u8::from(v.http_only) << 2;
        w.u8(flags);
        w.u8(match v.same_site {
            SameSite::Unspecified => 0,
            SameSite::None => 1,
            SameSite::Lax => 2,
            SameSite::Strict => 3,
        });
        w.i64(v.creation_ms);
        w.i64(v.last_access_ms);
        w.opt_i64(v.expires_ms);
        Ok(())
    }
    fn decode_value(r: &mut Reader<'_>) -> Result<CookieValue, StoreError> {
        let value = r.str(MAX_NAME_VALUE_BYTES)?;
        let flags = r.u8()?;
        if flags > 7 {
            return Err(StoreError::Malformed("cookie flags"));
        }
        let same_site = match r.u8()? {
            0 => SameSite::Unspecified,
            1 => SameSite::None,
            2 => SameSite::Lax,
            3 => SameSite::Strict,
            _ => return Err(StoreError::Malformed("cookie SameSite")),
        };
        Ok(CookieValue {
            value,
            host_only: flags & 1 != 0,
            secure: flags & 2 != 0,
            http_only: flags & 4 != 0,
            same_site,
            creation_ms: r.i64()?,
            last_access_ms: r.i64()?,
            expires_ms: r.opt_i64()?,
        })
    }
}

fn split(c: &StoredCookie) -> Result<(CookieKey, CookieValue), StoreError> {
    if c.name.len() + c.value.len() > MAX_NAME_VALUE_BYTES {
        return Err(StoreError::ValueTooLarge("cookie name and value"));
    }
    Ok((
        c.key(),
        CookieValue {
            value: c.value.clone(),
            host_only: c.host_only,
            secure: c.secure,
            http_only: c.http_only,
            same_site: c.same_site,
            creation_ms: c.creation_ms,
            last_access_ms: c.last_access_ms,
            expires_ms: c.expires_ms,
        },
    ))
}

fn join(k: &CookieKey, v: &CookieValue) -> StoredCookie {
    StoredCookie {
        partition: k.partition.clone(),
        name: k.name.clone(),
        value: v.value.clone(),
        domain: k.domain.clone(),
        path: k.path.clone(),
        host_only: v.host_only,
        secure: v.secure,
        http_only: v.http_only,
        same_site: v.same_site,
        creation_ms: v.creation_ms,
        last_access_ms: v.last_access_ms,
        expires_ms: v.expires_ms,
    }
}

/// The cookie table.
#[derive(Debug)]
pub struct CookieStore {
    table: Table<CookieSchema>,
}

impl CookieStore {
    /// Opens the table file at `path`.
    pub fn open(path: &Path, opts: LogOptions) -> Result<(CookieStore, TableReport), StoreError> {
        let (table, report) = Table::open(path, opts)?;
        Ok((CookieStore { table }, report))
    }

    /// Every stored cookie, sorted by key (`NetStore::load_cookies`).
    pub fn load_all(&self) -> Vec<StoredCookie> {
        let mut v: Vec<(&CookieKey, &CookieValue)> = self.table.iter().collect();
        v.sort_by(|a, b| a.0.cmp(b.0));
        v.into_iter().map(|(k, c)| join(k, c)).collect()
    }

    /// The cookie with `key`.
    pub fn get(&self, key: &CookieKey) -> Option<StoredCookie> {
        self.table.get(key).map(|v| join(key, v))
    }

    /// Saves a batch of changes in one write (`NetStore::save_cookie_changes`). The whole
    /// batch is refused if any cookie is over a cap.
    pub fn apply(&mut self, changes: &[CookieChange]) -> Result<(), StoreError> {
        let mut ops = Vec::with_capacity(changes.len());
        for c in changes {
            ops.push(match c {
                CookieChange::Upsert(c) => {
                    let (k, v) = split(c)?;
                    Op::Put(k, v)
                }
                CookieChange::Remove(k) => Op::Delete(k.clone()),
            });
        }
        if ops.is_empty() {
            return Ok(());
        }
        self.table.write(ops)
    }

    /// Removes cookies whose expiry is at or before `now_ms` (session cookies stay).
    pub fn expire(&mut self, now_ms: i64) -> Result<usize, StoreError> {
        self.table
            .remove_where(|_, v| v.expires_ms.is_some_and(|e| e <= now_ms))
    }

    /// Removes session cookies (no expiry): called at startup, since the last session ended.
    pub fn remove_session_cookies(&mut self) -> Result<usize, StoreError> {
        self.table.remove_where(|_, v| v.expires_ms.is_none())
    }

    /// Removes cookies created in `[from_ms, to_ms)` (`ClearData` with a time range).
    pub fn remove_created_between(
        &mut self,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<usize, StoreError> {
        self.table
            .remove_where(|_, v| v.creation_ms >= from_ms && v.creation_ms < to_ms)
    }

    /// Removes every cookie.
    pub fn clear(&mut self) -> Result<(), StoreError> {
        self.table.clear()
    }

    /// Number of cookies.
    pub fn len(&self) -> usize {
        self.table.len()
    }

    /// True if empty.
    pub fn is_empty(&self) -> bool {
        self.table.is_empty()
    }

    /// Size counters.
    pub fn stats(&self) -> TableStats {
        self.table.stats()
    }

    /// Forces unsynced data to disk.
    pub fn sync(&mut self) -> Result<(), StoreError> {
        self.table.sync()
    }
}
