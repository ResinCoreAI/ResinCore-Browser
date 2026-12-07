//! Table `history` (design §10): URL, title, last visit time and visit count, kept 90 days.
//!
//! One entry per URL. A visit rewrites the URL's entry (the old record becomes garbage that
//! compaction removes). Expiry is an explicit call ([`HistoryStore::expire`]) so opening stays
//! a pure read; the browser calls it after the first frame.

use std::path::Path;

use crate::codec::{Reader, Writer, clip_str};
use crate::log::{FRAME_OVERHEAD, LogOptions, MAX_PAYLOAD};
use crate::table::{Schema, Table, TableReport, TableStats};
use crate::{DAY_MS, MAX_TITLE_BYTES, MAX_URL_BYTES, StoreError};

/// How long an entry is kept after its last visit (design §10: 90 days).
pub const RETENTION_MS: i64 = 90 * DAY_MS;
/// Most URLs kept; recording a new URL at the cap evicts the least recently visited one.
pub const MAX_ENTRIES: usize = 200_000;

/// One history entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryEntry {
    /// The URL (the key).
    pub url: String,
    /// Last known page title (clipped to [`MAX_TITLE_BYTES`]).
    pub title: String,
    /// Time of the last visit, Unix ms.
    pub last_visit_ms: i64,
    /// Number of visits.
    pub visit_count: u32,
}

/// The stored part of an entry (the URL is the key).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Visit {
    /// Last known title.
    pub title: String,
    /// Time of the last visit, Unix ms.
    pub last_visit_ms: i64,
    /// Number of visits.
    pub visit_count: u32,
}

/// Schema of the `history` table.
#[derive(Debug)]
pub struct HistorySchema;

const _: () = assert!(FRAME_OVERHEAD + 4 + MAX_URL_BYTES + 4 + MAX_TITLE_BYTES + 12 <= MAX_PAYLOAD);

impl Schema for HistorySchema {
    const TAG: [u8; 4] = *b"hist";
    const MAX_ENTRIES: usize = MAX_ENTRIES;
    type Key = String;
    type Value = Visit;

    fn encode_key(key: &String, w: &mut Writer) -> Result<(), StoreError> {
        w.str(key, MAX_URL_BYTES, "url")
    }
    fn decode_key(r: &mut Reader<'_>) -> Result<String, StoreError> {
        r.str(MAX_URL_BYTES)
    }
    fn encode_value(v: &Visit, w: &mut Writer) -> Result<(), StoreError> {
        w.str(
            clip_str(&v.title, MAX_TITLE_BYTES),
            MAX_TITLE_BYTES,
            "title",
        )?;
        w.i64(v.last_visit_ms);
        w.u32(v.visit_count);
        Ok(())
    }
    fn decode_value(r: &mut Reader<'_>) -> Result<Visit, StoreError> {
        Ok(Visit {
            title: r.str(MAX_TITLE_BYTES)?,
            last_visit_ms: r.i64()?,
            visit_count: r.u32()?,
        })
    }
}

/// The history table.
#[derive(Debug)]
pub struct HistoryStore {
    table: Table<HistorySchema>,
}

fn entry(url: &str, v: &Visit) -> HistoryEntry {
    HistoryEntry {
        url: url.to_owned(),
        title: v.title.clone(),
        last_visit_ms: v.last_visit_ms,
        visit_count: v.visit_count,
    }
}

fn contains_ignore_ascii_case(hay: &str, needle: &str) -> bool {
    let (h, n) = (hay.as_bytes(), needle.as_bytes());
    n.is_empty() || h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

impl HistoryStore {
    /// Opens the table file at `path`. Only reads (no expiry, no compaction).
    pub fn open(path: &Path, opts: LogOptions) -> Result<(HistoryStore, TableReport), StoreError> {
        let (table, report) = Table::open(path, opts)?;
        Ok((HistoryStore { table }, report))
    }

    /// Records a visit to `url` at `now_ms`: count + 1, last visit = now, and the title if one
    /// is given (otherwise the old title stays).
    pub fn record_visit(
        &mut self,
        url: &str,
        title: Option<&str>,
        now_ms: i64,
    ) -> Result<(), StoreError> {
        if url.len() > MAX_URL_BYTES {
            return Err(StoreError::ValueTooLarge("url"));
        }
        let key = url.to_owned();
        let visit = match self.table.get(&key) {
            Some(old) => Visit {
                title: title.map_or_else(|| old.title.clone(), clip),
                last_visit_ms: now_ms.max(old.last_visit_ms),
                visit_count: old.visit_count.saturating_add(1),
            },
            None => {
                if self.table.len() >= MAX_ENTRIES {
                    self.evict_oldest()?;
                }
                Visit {
                    title: title.map(clip).unwrap_or_default(),
                    last_visit_ms: now_ms,
                    visit_count: 1,
                }
            }
        };
        self.table.put(key, visit)
    }

    fn evict_oldest(&mut self) -> Result<(), StoreError> {
        let oldest = self
            .table
            .iter()
            .min_by_key(|(_, v)| v.last_visit_ms)
            .map(|(k, _)| k.clone());
        if let Some(k) = oldest {
            self.table.delete(&k)?;
        }
        Ok(())
    }

    /// Sets the title of an existing entry (the page's `<title>` arrived after the visit).
    /// Returns false if the URL has no entry.
    pub fn set_title(&mut self, url: &str, title: &str) -> Result<bool, StoreError> {
        let key = url.to_owned();
        let Some(old) = self.table.get(&key) else {
            return Ok(false);
        };
        let title = clip(title);
        if old.title == title {
            return Ok(true);
        }
        let v = Visit {
            title,
            ..old.clone()
        };
        self.table.put(key, v)?;
        Ok(true)
    }

    /// The entry for `url`.
    pub fn get(&self, url: &str) -> Option<HistoryEntry> {
        self.table.get(&url.to_owned()).map(|v| entry(url, v))
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.table.len()
    }

    /// True if empty.
    pub fn is_empty(&self) -> bool {
        self.table.is_empty()
    }

    /// Every entry, in no particular order.
    pub fn entries(&self) -> Vec<HistoryEntry> {
        self.table.iter().map(|(k, v)| entry(k, v)).collect()
    }

    /// The `limit` most recently visited entries, newest first.
    pub fn recent(&self, limit: usize) -> Vec<HistoryEntry> {
        let mut all: Vec<(&String, &Visit)> = self.table.iter().collect();
        all.sort_by(|a, b| b.1.last_visit_ms.cmp(&a.1.last_visit_ms).then(a.0.cmp(b.0)));
        all.into_iter()
            .take(limit)
            .map(|(k, v)| entry(k, v))
            .collect()
    }

    /// Entries whose URL or title contains `query` (ASCII case-insensitive), most visited
    /// first, then most recent: address-bar suggestions.
    pub fn search(&self, query: &str, limit: usize) -> Vec<HistoryEntry> {
        let mut hits: Vec<(&String, &Visit)> = self
            .table
            .iter()
            .filter(|(k, v)| {
                contains_ignore_ascii_case(k, query) || contains_ignore_ascii_case(&v.title, query)
            })
            .collect();
        hits.sort_by(|a, b| {
            b.1.visit_count
                .cmp(&a.1.visit_count)
                .then(b.1.last_visit_ms.cmp(&a.1.last_visit_ms))
                .then(a.0.cmp(b.0))
        });
        hits.into_iter()
            .take(limit)
            .map(|(k, v)| entry(k, v))
            .collect()
    }

    /// Removes one URL.
    pub fn remove(&mut self, url: &str) -> Result<bool, StoreError> {
        self.table.delete(&url.to_owned())
    }

    /// Removes entries last visited in `[from_ms, to_ms)` ("clear the last hour").
    pub fn remove_range(&mut self, from_ms: i64, to_ms: i64) -> Result<usize, StoreError> {
        self.table
            .remove_where(|_, v| v.last_visit_ms >= from_ms && v.last_visit_ms < to_ms)
    }

    /// Removes entries older than the 90-day retention at `now_ms`.
    pub fn expire(&mut self, now_ms: i64) -> Result<usize, StoreError> {
        let cutoff = now_ms.saturating_sub(RETENTION_MS);
        self.table.remove_where(|_, v| v.last_visit_ms < cutoff)
    }

    /// Removes everything.
    pub fn clear(&mut self) -> Result<(), StoreError> {
        self.table.clear()
    }

    /// Size counters.
    pub fn stats(&self) -> TableStats {
        self.table.stats()
    }

    /// Compacts now regardless of the garbage ratio.
    pub fn compact(&mut self) -> Result<(), StoreError> {
        self.table.compact()
    }

    /// Syncs if the sync interval has passed.
    pub fn sync_if_due(&mut self) -> Result<(), StoreError> {
        self.table.sync_if_due()
    }

    /// Forces unsynced data to disk.
    pub fn sync(&mut self) -> Result<(), StoreError> {
        self.table.sync()
    }
}

fn clip(t: &str) -> String {
    clip_str(t, MAX_TITLE_BYTES).to_owned()
}
