//! Table `hsts` (design §10, §11.4): dynamic HSTS entries, one per host. Mirrors
//! `NetStore::load_hsts` / `save_hsts` (§4.5). A `max-age=0` header becomes a save with an
//! expiry at or before now, which removes the host.

use std::path::Path;

use crate::StoreError;
use crate::codec::{Reader, Writer};
use crate::log::LogOptions;
use crate::table::{Schema, Table, TableReport, TableStats};

/// Longest host name (DNS limit 253, with room for a trailing dot).
pub const MAX_HOST_BYTES: usize = 255;
/// Most hosts stored.
pub const MAX_ENTRIES: usize = 50_000;

/// One HSTS entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HstsEntry {
    /// Host name, lowercase ASCII (the key).
    pub host: String,
    /// `includeSubDomains`.
    pub include_subdomains: bool,
    /// When the entry expires, Unix ms (`received + max-age`).
    pub expires_ms: i64,
    /// When the header was received, Unix ms.
    pub created_ms: i64,
}

/// Stored part of an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HstsValue {
    include_subdomains: bool,
    expires_ms: i64,
    created_ms: i64,
}

/// Schema of the `hsts` table.
#[derive(Debug)]
pub struct HstsSchema;

impl Schema for HstsSchema {
    const TAG: [u8; 4] = *b"hsts";
    const MAX_ENTRIES: usize = MAX_ENTRIES;
    type Key = String;
    type Value = HstsValue;

    fn encode_key(k: &String, w: &mut Writer) -> Result<(), StoreError> {
        w.str(k, MAX_HOST_BYTES, "host")
    }
    fn decode_key(r: &mut Reader<'_>) -> Result<String, StoreError> {
        r.str(MAX_HOST_BYTES)
    }
    fn encode_value(v: &HstsValue, w: &mut Writer) -> Result<(), StoreError> {
        w.bool(v.include_subdomains);
        w.i64(v.expires_ms);
        w.i64(v.created_ms);
        Ok(())
    }
    fn decode_value(r: &mut Reader<'_>) -> Result<HstsValue, StoreError> {
        Ok(HstsValue {
            include_subdomains: r.bool()?,
            expires_ms: r.i64()?,
            created_ms: r.i64()?,
        })
    }
}

fn join(host: &str, v: &HstsValue) -> HstsEntry {
    HstsEntry {
        host: host.to_owned(),
        include_subdomains: v.include_subdomains,
        expires_ms: v.expires_ms,
        created_ms: v.created_ms,
    }
}

/// The HSTS table.
#[derive(Debug)]
pub struct HstsStore {
    table: Table<HstsSchema>,
}

impl HstsStore {
    /// Opens the table file at `path`.
    pub fn open(path: &Path, opts: LogOptions) -> Result<(HstsStore, TableReport), StoreError> {
        let (table, report) = Table::open(path, opts)?;
        Ok((HstsStore { table }, report))
    }

    /// Entries not expired at `now_ms`, sorted by host (`NetStore::load_hsts`).
    pub fn load(&self, now_ms: i64) -> Vec<HstsEntry> {
        let mut v: Vec<HstsEntry> = self
            .table
            .iter()
            .filter(|(_, v)| v.expires_ms > now_ms)
            .map(|(k, v)| join(k, v))
            .collect();
        v.sort_by(|a, b| a.host.cmp(&b.host));
        v
    }

    /// The entry for `host`, expired or not.
    pub fn get(&self, host: &str) -> Option<HstsEntry> {
        self.table.get(&host.to_owned()).map(|v| join(host, v))
    }

    /// Saves an entry (`NetStore::save_hsts`). An entry that is already expired at its own
    /// creation time (`max-age=0`) removes the host instead.
    pub fn save(&mut self, e: &HstsEntry) -> Result<(), StoreError> {
        if e.host.len() > MAX_HOST_BYTES {
            return Err(StoreError::ValueTooLarge("host"));
        }
        if e.expires_ms <= e.created_ms {
            self.table.delete(&e.host)?;
            return Ok(());
        }
        let v = HstsValue {
            include_subdomains: e.include_subdomains,
            expires_ms: e.expires_ms,
            created_ms: e.created_ms,
        };
        if self.table.get(&e.host) == Some(&v) {
            return Ok(());
        }
        self.table.put(e.host.clone(), v)
    }

    /// Removes one host.
    pub fn remove(&mut self, host: &str) -> Result<bool, StoreError> {
        self.table.delete(&host.to_owned())
    }

    /// Removes entries expired at `now_ms`.
    pub fn expire(&mut self, now_ms: i64) -> Result<usize, StoreError> {
        self.table.remove_where(|_, v| v.expires_ms <= now_ms)
    }

    /// Removes entries received in `[from_ms, to_ms)`.
    pub fn remove_created_between(
        &mut self,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<usize, StoreError> {
        self.table
            .remove_where(|_, v| v.created_ms >= from_ms && v.created_ms < to_ms)
    }

    /// Removes everything.
    pub fn clear(&mut self) -> Result<(), StoreError> {
        self.table.clear()
    }

    /// Number of entries.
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
