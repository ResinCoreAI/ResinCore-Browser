//! The record file: one append-only file per table (phase-3 design §10).
//!
//! # Format
//!
//! ```text
//! file   = header record*
//! header = magic "PTNSTORE" (8) | version u16 LE (= 1) | flags u16 LE (= 0) | table tag (4)
//! record = len u32 LE | crc u32 LE | kind u8 | payload (len bytes, len <= 1 MiB)
//! crc    = CRC-32 (IEEE) over  len (4 bytes LE) | kind | payload
//! ```
//!
//! `len` counts the payload only, so a frame is `9 + len` bytes. The checksum covers the
//! length field too, so a damaged length is caught rather than trusted. Kind 0 is never
//! written, so a run of zero bytes (what some file systems leave after a crash) never reads as
//! a record. The header is an addition to the record layout in design §10: it lets a table
//! refuse another table's file and lets later versions change the format.
//!
//! # Recovery
//!
//! Opening reads the whole file once and stops at the first frame that is incomplete, longer
//! than the cap, of kind 0, or whose checksum does not match. Everything before it is kept,
//! everything from it on is cut off (a torn write: the process died while appending). So a
//! file cut at any byte offset opens with exactly the records that ended at or before the cut.
//! A file shorter than the header that matches the start of the header opens empty. A file
//! with another magic or table tag is moved aside to `<name>.corrupt` and a fresh one starts;
//! a newer format version is refused with [`StoreError::UnsupportedVersion`] so that running an
//! older build never destroys a newer profile.
//!
//! # Writes and durability
//!
//! Each append is one `write` of the whole frame at the known end of the file; if it fails,
//! the file is cut back to the last good length so later appends are not hidden behind a
//! partial frame. `fsync` follows [`SyncPolicy`]: by default at most once per second after a
//! write, plus on [`RecordLog::sync`] and when the log is dropped with unsynced data.
//!
//! Compaction ([`RecordLog::replace`]) writes `<name>.tmp`, syncs it, closes the old handle,
//! renames the new file over the old one (and on Unix syncs the directory), then reopens. A
//! crash at any point leaves either the old or the new file complete; a leftover `.tmp` is
//! deleted on the next open.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::StoreError;
use crate::crc32::Crc32;

/// File magic, the first 8 bytes of every table file.
pub const MAGIC: [u8; 8] = *b"PTNSTORE";
/// Current format version.
pub const VERSION: u16 = 1;
/// Header length in bytes.
pub const HEADER_LEN: usize = 16;
/// Bytes of a frame before the payload: `len`, `crc`, `kind`.
pub const FRAME_OVERHEAD: usize = 9;
/// Largest payload of one record (design §10: 1 MiB).
pub const MAX_PAYLOAD: usize = 1 << 20;
/// Default cap on the size of one table file.
pub const DEFAULT_MAX_FILE_BYTES: u64 = 64 << 20;

/// When appended records are forced to disk with `fsync`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncPolicy {
    /// After a write, but not more often than once per interval (design §10: 1 s). Unsynced
    /// data is synced by the next write after the interval, [`RecordLog::sync_if_due`],
    /// [`RecordLog::sync`] or drop.
    Interval(Duration),
    /// After every write (slow; for data that must not be lost).
    Always,
    /// Never, not even on drop or around a compaction's rename (tests and benchmarks only:
    /// the OS still writes the data back, but a power cut may lose it, and a compaction is
    /// then no longer guaranteed atomic).
    Never,
}

impl Default for SyncPolicy {
    fn default() -> Self {
        SyncPolicy::Interval(Duration::from_secs(1))
    }
}

/// Options for opening a record file.
#[derive(Clone, Copy, Debug)]
pub struct LogOptions {
    /// `fsync` policy.
    pub sync: SyncPolicy,
    /// Largest file size; appends that would pass it fail with [`StoreError::Full`], and a
    /// larger file found on open is moved aside like a damaged one.
    pub max_file_bytes: u64,
}

impl Default for LogOptions {
    fn default() -> Self {
        LogOptions {
            sync: SyncPolicy::default(),
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
        }
    }
}

/// The header a table with `tag` writes.
pub fn header(tag: [u8; 4]) -> [u8; HEADER_LEN] {
    let mut h = [0u8; HEADER_LEN];
    h[..8].copy_from_slice(&MAGIC);
    h[8..10].copy_from_slice(&VERSION.to_le_bytes());
    h[12..16].copy_from_slice(&tag);
    h
}

/// Appends one encoded frame to `out`. Fails if the payload is over [`MAX_PAYLOAD`] or the
/// kind is 0.
pub fn encode_frame(out: &mut Vec<u8>, kind: u8, payload: &[u8]) -> Result<(), StoreError> {
    if kind == 0 {
        return Err(StoreError::Malformed("record kind 0 is reserved"));
    }
    if payload.len() > MAX_PAYLOAD {
        return Err(StoreError::RecordTooLarge);
    }
    let len = u32::try_from(payload.len()).map_err(|_| StoreError::RecordTooLarge)?;
    let len_le = len.to_le_bytes();
    let mut crc = Crc32::new();
    crc.update(&len_le);
    crc.update(&[kind]);
    crc.update(payload);
    out.extend_from_slice(&len_le);
    out.extend_from_slice(&crc.finish().to_le_bytes());
    out.push(kind);
    out.extend_from_slice(payload);
    Ok(())
}

/// Size of the frame holding a payload of `payload_len` bytes.
pub const fn frame_len(payload_len: usize) -> usize {
    FRAME_OVERHEAD + payload_len
}

/// What the header of a file says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderCheck {
    /// A complete, matching header; records start at [`HEADER_LEN`].
    Valid,
    /// Shorter than the header but equal to its start (a crash while creating the file): no
    /// records, the header must be written again.
    Partial,
    /// Not a store file of this table (another magic or tag): to be moved aside.
    Foreign,
    /// A store file of this table in a newer format version.
    Newer(u16),
}

/// Checks the header at the start of `data` for a table with `tag`.
pub fn check_header(data: &[u8], tag: [u8; 4]) -> HeaderCheck {
    let want = header(tag);
    if data.len() < HEADER_LEN {
        return if want.get(..data.len()) == Some(data) {
            HeaderCheck::Partial
        } else {
            HeaderCheck::Foreign
        };
    }
    let (Some(magic), Some(ver), Some(t)) = (data.get(..8), data.get(8..10), data.get(12..16))
    else {
        return HeaderCheck::Foreign;
    };
    if magic != MAGIC || t != tag {
        return HeaderCheck::Foreign;
    }
    let version = u16::from_le_bytes([ver[0], ver[1]]);
    if version != VERSION {
        return HeaderCheck::Newer(version);
    }
    HeaderCheck::Valid
}

/// Iterates the valid records of `data` starting at `start`, stopping at the first frame that
/// is incomplete or damaged. After the iterator is exhausted, [`Records::valid_len`] is the
/// offset just past the last valid frame.
#[derive(Debug)]
pub struct Records<'a> {
    data: &'a [u8],
    pos: usize,
    done: bool,
}

/// One record found by [`Records`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawRecord<'a> {
    /// Record kind (never 0).
    pub kind: u8,
    /// Payload bytes.
    pub payload: &'a [u8],
    /// Offset of the frame in the file.
    pub offset: usize,
}

impl RawRecord<'_> {
    /// Size of this record's frame.
    pub fn frame_len(&self) -> usize {
        frame_len(self.payload.len())
    }
}

impl<'a> Records<'a> {
    /// Records of `data` from byte `start` on.
    pub fn new(data: &'a [u8], start: usize) -> Records<'a> {
        Records {
            data,
            pos: start.min(data.len()),
            done: false,
        }
    }

    /// Offset just past the last valid record read so far.
    pub fn valid_len(&self) -> usize {
        self.pos
    }

    fn parse(&self) -> Option<RawRecord<'a>> {
        let at = self.pos;
        let head = self.data.get(at..at.checked_add(FRAME_OVERHEAD)?)?;
        let len_le = [head[0], head[1], head[2], head[3]];
        let len = usize::try_from(u32::from_le_bytes(len_le)).ok()?;
        if len > MAX_PAYLOAD {
            return None;
        }
        let stored_crc = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
        let kind = head[8];
        if kind == 0 {
            return None;
        }
        let body_start = at + FRAME_OVERHEAD;
        let payload = self.data.get(body_start..body_start.checked_add(len)?)?;
        let mut crc = Crc32::new();
        crc.update(&len_le);
        crc.update(&[kind]);
        crc.update(payload);
        if crc.finish() != stored_crc {
            return None;
        }
        Some(RawRecord {
            kind,
            payload,
            offset: at,
        })
    }
}

impl<'a> Iterator for Records<'a> {
    type Item = RawRecord<'a>;

    fn next(&mut self) -> Option<RawRecord<'a>> {
        if self.done {
            return None;
        }
        match self.parse() {
            Some(r) => {
                self.pos += r.frame_len();
                Some(r)
            }
            None => {
                self.done = true;
                None
            }
        }
    }
}

/// Receives the records of a file being opened.
pub trait RecordSink {
    /// Called once before the records with an upper bound on their number (frames whose
    /// length fields chain to the end; checksums not yet checked), so that the receiver can
    /// size its map once instead of growing it.
    fn reserve(&mut self, frames: usize) {
        let _ = frames;
    }
    /// Called for every valid record in file order.
    fn record(&mut self, rec: RawRecord<'_>);
}

impl<F: FnMut(RawRecord<'_>)> RecordSink for F {
    fn record(&mut self, rec: RawRecord<'_>) {
        self(rec)
    }
}

/// Counts the frames from `start` by following length fields only (no checksum), stopping at
/// the first frame that is over the cap or runs past the end. An upper bound on the valid
/// records, cheap enough to run before the real scan.
pub fn count_frames(data: &[u8], start: usize) -> usize {
    let mut pos = start;
    let mut n = 0;
    while let Some(head) = pos.checked_add(4).and_then(|end| data.get(pos..end)) {
        let len = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
        if len > MAX_PAYLOAD {
            break;
        }
        match pos.checked_add(FRAME_OVERHEAD + len) {
            Some(end) if end <= data.len() => {
                pos = end;
                n += 1;
            }
            _ => break,
        }
    }
    n
}

/// What opening a record file found and did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OpenInfo {
    /// File size before recovery.
    pub file_len: u64,
    /// File size after recovery (header plus every valid record).
    pub valid_len: u64,
    /// Bytes cut off the end (torn write or damage).
    pub dropped_tail_bytes: u64,
    /// Valid records read.
    pub records: u64,
    /// The file did not exist (or held only part of a header) and was created.
    pub created: bool,
    /// The file was not a valid file of this table and was moved to this path.
    pub quarantined: Option<PathBuf>,
}

/// An open table file positioned at its end.
#[derive(Debug)]
pub struct RecordLog {
    path: PathBuf,
    file: Option<File>,
    len: u64,
    tag: [u8; 4],
    opts: LogOptions,
    dirty: bool,
    last_sync: Option<Instant>,
    frame_buf: Vec<u8>,
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// Path of the temporary file a compaction of `path` writes.
pub fn tmp_path(path: &Path) -> PathBuf {
    sibling(path, ".tmp")
}

/// Path a damaged file at `path` is moved to.
pub fn corrupt_path(path: &Path) -> PathBuf {
    sibling(path, ".corrupt")
}

fn open_rw(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

/// Syncs the directory holding `path`, so a rename in it survives power loss (Unix only;
/// Windows has no directory handle for this and makes renames durable with the file).
fn sync_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        if let Some(dir) = path.parent() {
            let dir = if dir.as_os_str().is_empty() {
                Path::new(".")
            } else {
                dir
            };
            File::open(dir)?.sync_all()?;
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

impl RecordLog {
    /// Opens (or creates) the file at `path` for the table `tag`, giving every valid record to
    /// `sink` in file order, and cuts off a torn or damaged tail.
    ///
    /// A clean open only reads: nothing is written or synced unless recovery is needed.
    pub fn open(
        path: &Path,
        tag: [u8; 4],
        opts: LogOptions,
        sink: &mut impl RecordSink,
    ) -> Result<(RecordLog, OpenInfo), StoreError> {
        let mut info = OpenInfo::default();
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        // A compaction that did not finish: the original is still complete.
        match std::fs::remove_file(tmp_path(path)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }

        let mut file = open_rw(path)?;
        let file_len = file.metadata()?.len();
        info.file_len = file_len;
        let mut data = Vec::new();
        let too_big = file_len > opts.max_file_bytes;
        if !too_big {
            data.reserve(usize::try_from(file_len).unwrap_or(0));
            (&mut file)
                .take(opts.max_file_bytes.saturating_add(1))
                .read_to_end(&mut data)?;
        }
        let check = if too_big || data.len() as u64 > opts.max_file_bytes {
            HeaderCheck::Foreign
        } else {
            check_header(&data, tag)
        };
        let valid_len = match check {
            HeaderCheck::Newer(v) => return Err(StoreError::UnsupportedVersion(v)),
            HeaderCheck::Foreign => {
                drop(file);
                let dest = corrupt_path(path);
                std::fs::rename(path, &dest)?;
                info.quarantined = Some(dest);
                file = open_rw(path)?;
                0
            }
            HeaderCheck::Partial => 0,
            HeaderCheck::Valid => {
                sink.reserve(count_frames(&data, HEADER_LEN));
                let mut recs = Records::new(&data, HEADER_LEN);
                for r in &mut recs {
                    info.records += 1;
                    sink.record(r);
                }
                recs.valid_len()
            }
        };
        drop(data);

        let mut len = valid_len as u64;
        if valid_len == 0 {
            // New, partial or moved aside: write a fresh header.
            info.created = true;
            file.set_len(0)?;
            file.seek(SeekFrom::Start(0))?;
            file.write_all(&header(tag))?;
            if opts.sync != SyncPolicy::Never {
                file.sync_data()?;
            }
            len = HEADER_LEN as u64;
        } else if len < file_len {
            // Torn or damaged tail. Not synced: if the cut is lost in a crash, the next open
            // finds the same damage and cuts again.
            info.dropped_tail_bytes = file_len - len;
            file.set_len(len)?;
        }
        file.seek(SeekFrom::Start(len))?;
        info.valid_len = len;
        Ok((
            RecordLog {
                path: path.to_path_buf(),
                file: Some(file),
                len,
                tag,
                opts,
                dirty: false,
                last_sync: None,
                frame_buf: Vec::new(),
            },
            info,
        ))
    }

    /// The file path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Current file length (header plus records).
    pub fn len(&self) -> u64 {
        self.len
    }

    /// True if the file holds no records.
    pub fn is_empty(&self) -> bool {
        self.len <= HEADER_LEN as u64
    }

    /// The options the log was opened with.
    pub fn options(&self) -> LogOptions {
        self.opts
    }

    fn file(&mut self) -> Result<&mut File, StoreError> {
        self.file.as_mut().ok_or(StoreError::Closed)
    }

    /// Appends records in one write. Either all of them are written or, on error, none
    /// (the file is cut back to its previous length).
    pub fn append_many(&mut self, records: &[(u8, &[u8])]) -> Result<(), StoreError> {
        let mut buf = core::mem::take(&mut self.frame_buf);
        buf.clear();
        let built = records
            .iter()
            .try_for_each(|&(kind, payload)| encode_frame(&mut buf, kind, payload));
        let result = built.and_then(|()| self.write_frames(&buf));
        self.frame_buf = buf;
        result
    }

    /// Appends one record.
    pub fn append(&mut self, kind: u8, payload: &[u8]) -> Result<(), StoreError> {
        self.append_many(&[(kind, payload)])
    }

    fn write_frames(&mut self, frames: &[u8]) -> Result<(), StoreError> {
        if frames.is_empty() {
            return Ok(());
        }
        let new_len = self
            .len
            .checked_add(frames.len() as u64)
            .ok_or(StoreError::Full)?;
        if new_len > self.opts.max_file_bytes {
            return Err(StoreError::Full);
        }
        let good = self.len;
        let file = self.file()?;
        if let Err(e) = file.write_all(frames) {
            // Do not leave a partial frame that would hide later appends.
            let _ = file.set_len(good);
            let _ = file.seek(SeekFrom::Start(good));
            return Err(e.into());
        }
        self.len = new_len;
        self.dirty = true;
        match self.opts.sync {
            SyncPolicy::Always => self.sync()?,
            SyncPolicy::Interval(_) => self.sync_if_due()?,
            SyncPolicy::Never => {}
        }
        Ok(())
    }

    /// Syncs unsynced data if the sync interval has passed since the last sync.
    pub fn sync_if_due(&mut self) -> Result<(), StoreError> {
        let due = match (self.opts.sync, self.last_sync) {
            (SyncPolicy::Never, _) => false,
            (SyncPolicy::Always, _) | (SyncPolicy::Interval(_), None) => true,
            (SyncPolicy::Interval(d), Some(t)) => t.elapsed() >= d,
        };
        if due && self.dirty {
            self.sync()?;
        }
        Ok(())
    }

    /// Forces unsynced data to disk now (call on normal shutdown).
    pub fn sync(&mut self) -> Result<(), StoreError> {
        if self.dirty {
            self.file()?.sync_data()?;
            self.dirty = false;
        }
        self.last_sync = Some(Instant::now());
        Ok(())
    }

    /// Atomically replaces the whole file with a header followed by `frames` (already encoded
    /// with [`encode_frame`]). On error the old file is still in place and still open.
    pub fn replace(&mut self, frames: &[u8]) -> Result<(), StoreError> {
        let total = (HEADER_LEN as u64).saturating_add(frames.len() as u64);
        if total > self.opts.max_file_bytes {
            return Err(StoreError::Full);
        }
        let tmp = tmp_path(&self.path);
        let durable = self.opts.sync != SyncPolicy::Never;
        let written = (|| -> std::io::Result<()> {
            let mut f = File::create(&tmp)?;
            f.write_all(&header(self.tag))?;
            f.write_all(frames)?;
            if durable {
                f.sync_all()?;
            }
            Ok(())
        })();
        if let Err(e) = written {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
        // Make what is in the old file durable before it can be replaced (not needed for
        // correctness, the new file holds everything, but keeps `dirty` meaningful).
        self.dirty = false;
        // Close the old handle first: Windows refuses to replace a file that is open without
        // delete sharing, and the old handle must not be written after the rename.
        self.file = None;
        if let Err(e) = std::fs::rename(&tmp, &self.path) {
            let _ = std::fs::remove_file(&tmp);
            let mut f = open_rw(&self.path)?;
            f.seek(SeekFrom::Start(self.len))?;
            self.file = Some(f);
            return Err(e.into());
        }
        if durable {
            sync_dir(&self.path)?;
        }
        let mut f = open_rw(&self.path)?;
        f.seek(SeekFrom::Start(total))?;
        self.file = Some(f);
        self.len = total;
        self.last_sync = Some(Instant::now());
        Ok(())
    }
}

impl Drop for RecordLog {
    fn drop(&mut self) {
        if self.dirty && self.opts.sync != SyncPolicy::Never {
            let _ = self.sync();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(recs: &[(u8, &[u8])]) -> Vec<u8> {
        let mut out = header(*b"test").to_vec();
        for &(k, p) in recs {
            encode_frame(&mut out, k, p).unwrap();
        }
        out
    }

    #[test]
    fn header_checks() {
        let h = header(*b"test");
        assert_eq!(check_header(&h, *b"test"), HeaderCheck::Valid);
        assert_eq!(check_header(&h, *b"tes2"), HeaderCheck::Foreign);
        for n in 0..HEADER_LEN {
            assert_eq!(check_header(&h[..n], *b"test"), HeaderCheck::Partial);
        }
        assert_eq!(check_header(b"XX", *b"test"), HeaderCheck::Foreign);
        let mut newer = h;
        newer[8] = 2;
        assert_eq!(check_header(&newer, *b"test"), HeaderCheck::Newer(2));
    }

    #[test]
    fn records_round_trip_and_stop_at_damage() {
        let data = frames(&[(1, b"abc"), (2, b""), (3, &[7u8; 300])]);
        let mut it = Records::new(&data, HEADER_LEN);
        let got: Vec<_> = (&mut it).map(|r| (r.kind, r.payload.len())).collect();
        assert_eq!(got, vec![(1, 3), (2, 0), (3, 300)]);
        assert_eq!(it.valid_len(), data.len());

        // Flip one bit in the second record's payload length: it and all later ones go.
        let mut bad = data.clone();
        let second = HEADER_LEN + frame_len(3);
        bad[second] ^= 1;
        let mut it = Records::new(&bad, HEADER_LEN);
        assert_eq!((&mut it).count(), 1);
        assert_eq!(it.valid_len(), second);
    }

    #[test]
    fn zero_bytes_never_validate() {
        let mut data = frames(&[(1, b"x")]);
        let good = data.len();
        data.extend_from_slice(&[0u8; 64]);
        let mut it = Records::new(&data, HEADER_LEN);
        assert_eq!((&mut it).count(), 1);
        assert_eq!(it.valid_len(), good);
        let zeros = [0u8; 4096];
        assert_eq!(Records::new(&zeros, 0).count(), 0);
    }

    #[test]
    fn oversized_and_kind_zero_refused() {
        let mut v = Vec::new();
        assert!(encode_frame(&mut v, 0, b"").is_err());
        assert!(encode_frame(&mut v, 1, &vec![0u8; MAX_PAYLOAD + 1]).is_err());
        assert!(encode_frame(&mut v, 1, &vec![0u8; MAX_PAYLOAD]).is_ok());
    }
}
