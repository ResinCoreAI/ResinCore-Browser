//! Table `downloads` (design §10, §11.5): the download list shown in the shell.

use std::path::Path;

use crate::codec::{Reader, Writer};
use crate::log::{FRAME_OVERHEAD, LogOptions, MAX_PAYLOAD};
use crate::table::{Schema, Table, TableReport, TableStats};
use crate::{MAX_URL_BYTES, StoreError};

/// Longest target path (UTF-8).
pub const MAX_PATH_BYTES: usize = 64 * 1024;
/// Longest MIME type.
pub const MAX_MIME_BYTES: usize = 256;
/// Most downloads listed.
pub const MAX_ENTRIES: usize = 10_000;

/// State of a download.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadState {
    /// Being written to `<name>.part`.
    InProgress,
    /// Finished and renamed to its final name.
    Complete,
    /// Failed (network or disk error).
    Failed,
    /// Cancelled by the user.
    Cancelled,
    /// Was in progress when the browser stopped.
    Interrupted,
}

/// One download.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadRecord {
    /// Id (the key).
    pub id: u64,
    /// Source URL.
    pub url: String,
    /// Final file path.
    pub target_path: String,
    /// MIME type from the response.
    pub mime: String,
    /// State.
    pub state: DownloadState,
    /// Bytes received.
    pub received_bytes: u64,
    /// Total size, if known.
    pub total_bytes: Option<u64>,
    /// Start time, Unix ms.
    pub started_ms: i64,
    /// End time, Unix ms, once no longer in progress.
    pub finished_ms: Option<i64>,
}

/// Schema of the `downloads` table.
#[derive(Debug)]
pub struct DownloadSchema;

const _: () = assert!(
    FRAME_OVERHEAD + 8 + 4 + MAX_URL_BYTES + 4 + MAX_PATH_BYTES + 4 + MAX_MIME_BYTES + 40
        <= MAX_PAYLOAD
);

fn state_byte(s: DownloadState) -> u8 {
    match s {
        DownloadState::InProgress => 0,
        DownloadState::Complete => 1,
        DownloadState::Failed => 2,
        DownloadState::Cancelled => 3,
        DownloadState::Interrupted => 4,
    }
}

impl Schema for DownloadSchema {
    const TAG: [u8; 4] = *b"dlds";
    const MAX_ENTRIES: usize = MAX_ENTRIES;
    type Key = u64;
    type Value = DownloadRecord;

    fn encode_key(k: &u64, w: &mut Writer) -> Result<(), StoreError> {
        w.u64(*k);
        Ok(())
    }
    fn decode_key(r: &mut Reader<'_>) -> Result<u64, StoreError> {
        r.u64()
    }
    fn encode_value(v: &DownloadRecord, w: &mut Writer) -> Result<(), StoreError> {
        w.str(&v.url, MAX_URL_BYTES, "url")?;
        w.str(&v.target_path, MAX_PATH_BYTES, "download path")?;
        w.str(&v.mime, MAX_MIME_BYTES, "mime")?;
        w.u8(state_byte(v.state));
        w.u64(v.received_bytes);
        w.opt_u64(v.total_bytes);
        w.i64(v.started_ms);
        w.opt_i64(v.finished_ms);
        Ok(())
    }
    fn decode_value(r: &mut Reader<'_>) -> Result<DownloadRecord, StoreError> {
        let url = r.str(MAX_URL_BYTES)?;
        let target_path = r.str(MAX_PATH_BYTES)?;
        let mime = r.str(MAX_MIME_BYTES)?;
        let state = match r.u8()? {
            0 => DownloadState::InProgress,
            1 => DownloadState::Complete,
            2 => DownloadState::Failed,
            3 => DownloadState::Cancelled,
            4 => DownloadState::Interrupted,
            _ => return Err(StoreError::Malformed("download state")),
        };
        Ok(DownloadRecord {
            id: 0,
            url,
            target_path,
            mime,
            state,
            received_bytes: r.u64()?,
            total_bytes: r.opt_u64()?,
            started_ms: r.i64()?,
            finished_ms: r.opt_i64()?,
        })
    }
}

/// The download table.
#[derive(Debug)]
pub struct DownloadStore {
    table: Table<DownloadSchema>,
    next_id: u64,
}

fn with_id(id: u64, r: &DownloadRecord) -> DownloadRecord {
    DownloadRecord { id, ..r.clone() }
}

impl DownloadStore {
    /// Opens the table file at `path`.
    pub fn open(path: &Path, opts: LogOptions) -> Result<(DownloadStore, TableReport), StoreError> {
        let (table, report) = Table::open(path, opts)?;
        let next_id = table
            .iter()
            .map(|(k, _)| *k)
            .max()
            .map_or(1, |m: u64| m.saturating_add(1));
        Ok((DownloadStore { table, next_id }, report))
    }

    /// Adds a download (its `id` is ignored); returns the assigned id. At the cap, the oldest
    /// finished download is dropped to make room.
    pub fn add(&mut self, rec: &DownloadRecord) -> Result<u64, StoreError> {
        if self.table.len() >= MAX_ENTRIES {
            let oldest = self
                .table
                .iter()
                .filter(|(_, r)| r.state != DownloadState::InProgress)
                .min_by_key(|(k, r)| (r.started_ms, **k))
                .map(|(k, _)| *k);
            if let Some(k) = oldest {
                self.table.delete(&k)?;
            }
        }
        let id = self.next_id;
        self.table.put(id, with_id(0, rec))?;
        self.next_id = self.next_id.saturating_add(1);
        Ok(id)
    }

    /// Replaces an existing download's record (progress, state).
    pub fn update(&mut self, rec: &DownloadRecord) -> Result<(), StoreError> {
        if !self.table.contains(&rec.id) {
            return Err(StoreError::NotFound);
        }
        self.table.put(rec.id, with_id(0, rec))
    }

    /// The download with `id`.
    pub fn get(&self, id: u64) -> Option<DownloadRecord> {
        self.table.get(&id).map(|r| with_id(id, r))
    }

    /// Every download, newest first.
    pub fn list(&self) -> Vec<DownloadRecord> {
        let mut v: Vec<DownloadRecord> = self.table.iter().map(|(k, r)| with_id(*k, r)).collect();
        v.sort_by(|a, b| b.started_ms.cmp(&a.started_ms).then(b.id.cmp(&a.id)));
        v
    }

    /// Marks downloads still in progress as interrupted (call at startup: the process that
    /// was writing them is gone). Returns how many changed.
    pub fn mark_interrupted(&mut self, now_ms: i64) -> Result<usize, StoreError> {
        let ops: Vec<_> = self
            .table
            .iter()
            .filter(|(_, r)| r.state == DownloadState::InProgress)
            .map(|(k, r)| {
                crate::table::Op::Put(
                    *k,
                    DownloadRecord {
                        state: DownloadState::Interrupted,
                        finished_ms: Some(now_ms),
                        ..r.clone()
                    },
                )
            })
            .collect();
        let n = ops.len();
        if n > 0 {
            self.table.write(ops)?;
        }
        Ok(n)
    }

    /// Removes one download from the list (the file is not touched).
    pub fn remove(&mut self, id: u64) -> Result<bool, StoreError> {
        self.table.delete(&id)
    }

    /// Removes every download that is not in progress.
    pub fn clear_finished(&mut self) -> Result<usize, StoreError> {
        self.table
            .remove_where(|_, r| r.state != DownloadState::InProgress)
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
