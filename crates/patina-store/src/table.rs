//! A keyed table on top of a [`RecordLog`]: the in-memory index of design §10.
//!
//! Every table is a map from key to value. The log holds `Put(key, value)` records (kind 1)
//! and `Delete(key)` records (kind 2); replaying them in order rebuilds the map. A record whose
//! checksum is right but whose payload does not decode (a newer build's kind, or damage the
//! checksum missed) is skipped, never fatal: framing is intact, so later records still read.
//!
//! The table tracks how many file bytes are live (the frames of the current value of every
//! key). The rest is garbage. After a write, when the file is over 1 MiB and more than half of
//! it is garbage, the table compacts: it re-encodes every live entry into a new file and
//! atomically replaces the old one (design §10). Opening never compacts or writes (apart from
//! crash recovery in [`RecordLog::open`]), so open time stays a pure read.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::hash::Hash;
use std::path::Path;

use crate::StoreError;
use crate::codec::{Reader, Writer};
use crate::log::{
    HEADER_LEN, LogOptions, OpenInfo, RawRecord, RecordLog, RecordSink, encode_frame, frame_len,
};

/// Record kind of a put.
pub const KIND_PUT: u8 = 1;
/// Record kind of a delete.
pub const KIND_DELETE: u8 = 2;

/// Compaction starts only once the file is larger than this (design §10: 1 MiB).
pub const COMPACT_MIN_FILE_BYTES: u64 = 1 << 20;

/// The key and value types of one table and their encoding.
pub trait Schema {
    /// Tag written in the file header; a file with another tag is not opened.
    const TAG: [u8; 4];
    /// Most entries the table holds. Replay ignores new keys past it, and writes that would
    /// pass it fail with [`StoreError::TooManyEntries`].
    const MAX_ENTRIES: usize;
    /// Key type.
    type Key: Eq + Hash + Clone + core::fmt::Debug;
    /// Value type.
    type Value: core::fmt::Debug;
    /// Encodes a key (must be self-delimiting: the value follows it in a put).
    fn encode_key(key: &Self::Key, w: &mut Writer) -> Result<(), StoreError>;
    /// Decodes a key.
    fn decode_key(r: &mut Reader<'_>) -> Result<Self::Key, StoreError>;
    /// Encodes a value.
    fn encode_value(value: &Self::Value, w: &mut Writer) -> Result<(), StoreError>;
    /// Decodes a value.
    fn decode_value(r: &mut Reader<'_>) -> Result<Self::Value, StoreError>;
}

/// One write in a batch.
#[derive(Clone, Debug)]
pub enum Op<K, V> {
    /// Insert or replace.
    Put(K, V),
    /// Remove (a no-op if absent).
    Delete(K),
}

#[derive(Debug)]
struct Slot<V> {
    value: V,
    frame: u32,
}

/// The map a table's records replay into. Used by [`Table::open`] and directly by the fuzz
/// target, so both go through the same code.
#[derive(Debug)]
pub struct Replay<S: Schema> {
    map: HashMap<S::Key, Slot<S::Value>>,
    live: u64,
    skipped: u64,
}

impl<S: Schema> Default for Replay<S> {
    fn default() -> Self {
        Replay {
            map: HashMap::new(),
            live: 0,
            skipped: 0,
        }
    }
}

fn decode_put<S: Schema>(payload: &[u8]) -> Result<(S::Key, S::Value), StoreError> {
    let mut r = Reader::new(payload);
    let k = S::decode_key(&mut r)?;
    let v = S::decode_value(&mut r)?;
    r.finish()?;
    Ok((k, v))
}

fn decode_delete<S: Schema>(payload: &[u8]) -> Result<S::Key, StoreError> {
    let mut r = Reader::new(payload);
    let k = S::decode_key(&mut r)?;
    r.finish()?;
    Ok(k)
}

impl<S: Schema> Replay<S> {
    /// Applies one record.
    pub fn apply(&mut self, rec: RawRecord<'_>) {
        match rec.kind {
            KIND_PUT => match decode_put::<S>(rec.payload) {
                Ok((k, v)) => {
                    let frame = u32::try_from(rec.frame_len()).unwrap_or(u32::MAX);
                    let at_cap = self.map.len() >= S::MAX_ENTRIES;
                    match self.map.entry(k) {
                        Entry::Occupied(mut e) => {
                            self.live -= u64::from(e.get().frame);
                            self.live += u64::from(frame);
                            e.insert(Slot { value: v, frame });
                        }
                        Entry::Vacant(e) => {
                            if at_cap {
                                self.skipped += 1;
                            } else {
                                self.live += u64::from(frame);
                                e.insert(Slot { value: v, frame });
                            }
                        }
                    }
                }
                Err(_) => self.skipped += 1,
            },
            KIND_DELETE => match decode_delete::<S>(rec.payload) {
                Ok(k) => {
                    if let Some(old) = self.map.remove(&k) {
                        self.live -= u64::from(old.frame);
                    }
                }
                Err(_) => self.skipped += 1,
            },
            _ => self.skipped += 1,
        }
    }

    /// Entries in the map.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// True if the map is empty.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Records skipped because they did not decode (or were over the entry cap).
    pub fn skipped(&self) -> u64 {
        self.skipped
    }

    /// Bytes of live frames.
    pub fn live_bytes(&self) -> u64 {
        self.live
    }

    /// Iterates the entries.
    pub fn iter(&self) -> impl Iterator<Item = (&S::Key, &S::Value)> {
        self.map.iter().map(|(k, s)| (k, &s.value))
    }

    /// Re-encodes every entry as frames (what compaction writes).
    pub fn encode_frames(&self) -> Result<Vec<u8>, StoreError> {
        let mut out = Vec::with_capacity(usize::try_from(self.live).unwrap_or(0));
        let mut w = Writer::new();
        for (k, s) in &self.map {
            w.clear();
            S::encode_key(k, &mut w)?;
            S::encode_value(&s.value, &mut w)?;
            encode_frame(&mut out, KIND_PUT, w.as_bytes())?;
        }
        Ok(out)
    }
}

impl<S: Schema> RecordSink for Replay<S> {
    fn reserve(&mut self, frames: usize) {
        self.map.reserve(frames.min(S::MAX_ENTRIES));
    }
    fn record(&mut self, rec: RawRecord<'_>) {
        self.apply(rec);
    }
}

/// What opening a table found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TableReport {
    /// What the record file layer found and did.
    pub file: OpenInfo,
    /// Entries after replay.
    pub entries: usize,
    /// Valid records that were skipped (did not decode, or over the entry cap).
    pub skipped_records: u64,
}

/// Size counters of a table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableStats {
    /// Entries.
    pub entries: usize,
    /// File bytes holding current values.
    pub live_bytes: u64,
    /// File size.
    pub file_bytes: u64,
}

impl TableStats {
    /// File bytes that are not live (old values, deletes).
    pub fn garbage_bytes(&self) -> u64 {
        self.file_bytes
            .saturating_sub(HEADER_LEN as u64)
            .saturating_sub(self.live_bytes)
    }
}

/// An open table.
#[derive(Debug)]
pub struct Table<S: Schema> {
    log: RecordLog,
    data: Replay<S>,
    compactions: u64,
}

impl<S: Schema> Table<S> {
    /// Opens the table file at `path`, replaying it into memory.
    pub fn open(path: &Path, opts: LogOptions) -> Result<(Table<S>, TableReport), StoreError> {
        let mut data = Replay::<S>::default();
        let (log, file) = RecordLog::open(path, S::TAG, opts, &mut data)?;
        let report = TableReport {
            file,
            entries: data.len(),
            skipped_records: data.skipped(),
        };
        Ok((
            Table {
                log,
                data,
                compactions: 0,
            },
            report,
        ))
    }

    /// The value for `key`.
    pub fn get(&self, key: &S::Key) -> Option<&S::Value> {
        self.data.map.get(key).map(|s| &s.value)
    }

    /// True if `key` is present.
    pub fn contains(&self, key: &S::Key) -> bool {
        self.data.map.contains_key(key)
    }

    /// Entries.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// True if empty.
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Iterates the entries in no particular order.
    pub fn iter(&self) -> impl Iterator<Item = (&S::Key, &S::Value)> {
        self.data.iter()
    }

    /// Size counters.
    pub fn stats(&self) -> TableStats {
        TableStats {
            entries: self.data.len(),
            live_bytes: self.data.live,
            file_bytes: self.log.len(),
        }
    }

    /// Compactions done since open.
    pub fn compactions(&self) -> u64 {
        self.compactions
    }

    /// Inserts or replaces one entry.
    pub fn put(&mut self, key: S::Key, value: S::Value) -> Result<(), StoreError> {
        self.write(vec![Op::Put(key, value)])
    }

    /// Removes one entry; returns whether it was present (nothing is written if not).
    pub fn delete(&mut self, key: &S::Key) -> Result<bool, StoreError> {
        if !self.contains(key) {
            return Ok(false);
        }
        self.write(vec![Op::Delete(key.clone())])?;
        Ok(true)
    }

    /// Removes every entry for which `remove` returns true, in one write.
    pub fn remove_where(
        &mut self,
        mut remove: impl FnMut(&S::Key, &S::Value) -> bool,
    ) -> Result<usize, StoreError> {
        let keys: Vec<S::Key> = self
            .iter()
            .filter(|(k, v)| remove(k, v))
            .map(|(k, _)| k.clone())
            .collect();
        let n = keys.len();
        if n == 0 {
            return Ok(0);
        }
        if n == self.len() {
            self.clear()?;
            return Ok(n);
        }
        self.write(keys.into_iter().map(Op::Delete).collect())?;
        Ok(n)
    }

    /// Applies a batch of writes as one append (one `write` call). The batch is checked and
    /// encoded fully before anything is written, so an invalid entry writes nothing. A crash
    /// during the write keeps a prefix of the batch.
    pub fn write(&mut self, ops: Vec<Op<S::Key, S::Value>>) -> Result<(), StoreError> {
        // Encode everything and check the entry cap before writing anything.
        let mut payloads: Vec<(u8, Vec<u8>)> = Vec::with_capacity(ops.len());
        let mut last_op: HashMap<&S::Key, bool> = HashMap::new();
        for op in &ops {
            let mut w = Writer::new();
            match op {
                Op::Put(k, v) => {
                    S::encode_key(k, &mut w)?;
                    S::encode_value(v, &mut w)?;
                    last_op.insert(k, true);
                    payloads.push((KIND_PUT, w.into_bytes()));
                }
                Op::Delete(k) => {
                    S::encode_key(k, &mut w)?;
                    last_op.insert(k, false);
                    payloads.push((KIND_DELETE, w.into_bytes()));
                }
            }
        }
        let mut added = 0usize;
        let mut removed = 0usize;
        for (k, present) in &last_op {
            match (*present, self.contains(k)) {
                (true, false) => added += 1,
                (false, true) => removed += 1,
                _ => {}
            }
        }
        drop(last_op);
        if added > removed && self.len() + added - removed > S::MAX_ENTRIES {
            return Err(StoreError::TooManyEntries);
        }

        let refs: Vec<(u8, &[u8])> = payloads.iter().map(|(k, p)| (*k, p.as_slice())).collect();
        match self.log.append_many(&refs) {
            Err(StoreError::Full) if self.stats().garbage_bytes() > 0 => {
                self.compact()?;
                self.log.append_many(&refs)?;
            }
            other => other?,
        }
        drop(refs);

        for (op, (_, payload)) in ops.into_iter().zip(payloads) {
            let frame = u32::try_from(frame_len(payload.len())).unwrap_or(u32::MAX);
            match op {
                Op::Put(k, v) => {
                    let old = self.data.map.insert(k, Slot { value: v, frame });
                    if let Some(old) = old {
                        self.data.live -= u64::from(old.frame);
                    }
                    self.data.live += u64::from(frame);
                }
                Op::Delete(k) => {
                    if let Some(old) = self.data.map.remove(&k) {
                        self.data.live -= u64::from(old.frame);
                    }
                }
            }
        }
        // The batch is written and applied: a failed automatic compaction must not report
        // it as failed (callers would retry or reuse ids). It is tried again after the next
        // write; a lost file handle shows up there as `StoreError::Closed`.
        self.maybe_compact();
        Ok(())
    }

    /// True when design §10's compaction rule holds: file over 1 MiB and more than half
    /// garbage.
    pub fn needs_compaction(&self) -> bool {
        let s = self.stats();
        s.file_bytes > COMPACT_MIN_FILE_BYTES && s.garbage_bytes() * 2 > s.file_bytes
    }

    fn maybe_compact(&mut self) {
        if self.needs_compaction() {
            let _ = self.compact();
        }
    }

    /// Rewrites the file with only the live entries (atomic replace).
    pub fn compact(&mut self) -> Result<(), StoreError> {
        let frames = self.data.encode_frames()?;
        self.log.replace(&frames)?;
        self.compactions += 1;
        Ok(())
    }

    /// Removes every entry (atomic replace with an empty file).
    pub fn clear(&mut self) -> Result<(), StoreError> {
        self.log.replace(&[])?;
        self.data.map.clear();
        self.data.live = 0;
        Ok(())
    }

    /// Syncs if the sync interval has passed (call from a timer).
    pub fn sync_if_due(&mut self) -> Result<(), StoreError> {
        self.log.sync_if_due()
    }

    /// Forces unsynced data to disk (normal shutdown).
    pub fn sync(&mut self) -> Result<(), StoreError> {
        self.log.sync()
    }
}
