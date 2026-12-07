//! Log-structured storage (phase-3 design §10): append-only record files with CRC, torn-tail
//! recovery and compaction, holding history, bookmarks, the session journal, cookies, HSTS,
//! downloads, settings and the HTTP cache index.
//!
//! Layers, bottom up:
//!
//! - [`log`]: one append-only file per table. Record = `u32 len | u32 crc32 | u8 kind |
//!   payload` (payload ≤ 1 MiB) after a 16-byte header. Opening keeps every complete record
//!   and cuts off a torn tail, so a file cut at any byte opens cleanly. Compaction writes a new
//!   file, syncs it and renames it over the old one.
//! - [`table`]: a keyed map replayed from put/delete records, with live-byte accounting and
//!   compaction when the file is over 1 MiB and more than half garbage.
//! - Typed stores, one per table of design §10: [`history`], [`bookmarks`], [`session`],
//!   [`cookies`], [`hsts`], [`downloads`], [`settings`], plus [`cache`] (HTTP cache index and
//!   body files, design §11.3) and [`profile`] (file names inside a profile directory).
//!
//! Every store is storage only: cookie matching, cache freshness and HSTS policy belong to
//! `resincore-net`; this crate keeps what it is given, bounded, and gives it back after a crash.
//! Times are Unix milliseconds (`i64`), passed in by the caller so that tests are deterministic
//! ([`now_ms`] reads the clock).
//!
//! The crate has no dependencies and uses only `std`, so it builds on every target.

pub mod bookmarks;
pub mod cache;
pub mod codec;
pub mod cookies;
pub mod crc32;
pub mod downloads;
#[doc(hidden)]
pub mod fuzzing;
pub mod history;
pub mod hsts;
pub mod log;
pub mod profile;
pub mod session;
pub mod settings;
pub mod table;

pub use log::{LogOptions, OpenInfo, SyncPolicy};
pub use table::{TableReport, TableStats};

/// Errors of the store.
#[derive(Debug)]
pub enum StoreError {
    /// An I/O error from the file system.
    Io(std::io::Error),
    /// The file is a store file of a newer format version than this build reads.
    UnsupportedVersion(u16),
    /// A record payload would be over 1 MiB.
    RecordTooLarge,
    /// A field is over its cap (the name says which); nothing was written.
    ValueTooLarge(&'static str),
    /// The write would make the file larger than its cap even after compaction.
    Full,
    /// The write would put the table over its entry cap.
    TooManyEntries,
    /// A payload did not decode (the text says why).
    Malformed(&'static str),
    /// The item does not exist (for example a bookmark parent).
    NotFound,
    /// The operation is not allowed (the text says why), for example moving a folder into
    /// itself.
    Invalid(&'static str),
    /// The file handle was lost after a failed compaction; reopen the table.
    Closed,
}

impl core::fmt::Display for StoreError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            StoreError::Io(e) => write!(f, "store I/O error: {e}"),
            StoreError::UnsupportedVersion(v) => {
                write!(
                    f,
                    "store file has format version {v}, newer than this build"
                )
            }
            StoreError::RecordTooLarge => f.write_str("store record over 1 MiB"),
            StoreError::ValueTooLarge(what) => write!(f, "store field over its cap: {what}"),
            StoreError::Full => f.write_str("store file is at its size cap"),
            StoreError::TooManyEntries => f.write_str("store table is at its entry cap"),
            StoreError::Malformed(why) => write!(f, "malformed store record: {why}"),
            StoreError::NotFound => f.write_str("store item not found"),
            StoreError::Invalid(why) => write!(f, "invalid store operation: {why}"),
            StoreError::Closed => f.write_str("store file is closed"),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StoreError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for StoreError {
    fn from(e: std::io::Error) -> Self {
        StoreError::Io(e)
    }
}

/// The current time as Unix milliseconds (0 if the clock is before 1970).
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Longest URL any table stores (longer ones are refused with [`StoreError::ValueTooLarge`]).
pub const MAX_URL_BYTES: usize = 64 * 1024;
/// Longest title any table stores (longer, page-controlled titles are clipped).
pub const MAX_TITLE_BYTES: usize = 4 * 1024;

/// One day in milliseconds.
pub const DAY_MS: i64 = 24 * 60 * 60 * 1000;

// Stores are moved into the network process's service and across threads.
const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<history::HistoryStore>();
    assert_send::<bookmarks::BookmarkStore>();
    assert_send::<session::SessionStore>();
    assert_send::<cookies::CookieStore>();
    assert_send::<hsts::HstsStore>();
    assert_send::<downloads::DownloadStore>();
    assert_send::<settings::SettingsStore>();
    assert_send::<cache::CacheStore>();
};
