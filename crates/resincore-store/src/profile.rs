//! File names of the tables inside a profile directory (design §10).
//!
//! The directory itself comes from `resincore-platform` (or `--profile <dir>`); this module only
//! names the files, so each table can be opened on its own schedule: settings and the session
//! stub before the first frame, history and bookmarks after it, cookies and HSTS by the
//! network side.

use std::path::{Path, PathBuf};

use crate::StoreError;
use crate::bookmarks::BookmarkStore;
use crate::cookies::CookieStore;
use crate::downloads::DownloadStore;
use crate::history::HistoryStore;
use crate::hsts::HstsStore;
use crate::log::LogOptions;
use crate::session::{SessionStore, SessionStub};
use crate::settings::SettingsStore;
use crate::table::TableReport;

/// File of the `history` table.
pub const HISTORY_FILE: &str = "history.log";
/// File of the `bookmarks` table.
pub const BOOKMARKS_FILE: &str = "bookmarks.log";
/// File of the `session` table.
pub const SESSION_FILE: &str = "session.log";
/// File of the session stub.
pub const SESSION_STUB_FILE: &str = "session-stub.bin";
/// File of the `cookies` table.
pub const COOKIES_FILE: &str = "cookies.log";
/// File of the `hsts` table.
pub const HSTS_FILE: &str = "hsts.log";
/// File of the `downloads` table.
pub const DOWNLOADS_FILE: &str = "downloads.log";
/// File of the `settings` table.
pub const SETTINGS_FILE: &str = "settings.log";

/// A profile directory and the options its tables are opened with.
#[derive(Clone, Debug)]
pub struct Profile {
    dir: PathBuf,
    opts: LogOptions,
}

impl Profile {
    /// A profile in `dir` (nothing is opened or created until a table is opened).
    pub fn new(dir: &Path, opts: LogOptions) -> Profile {
        Profile {
            dir: dir.to_path_buf(),
            opts,
        }
    }

    /// The directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Path of a file in the profile.
    pub fn path(&self, file: &str) -> PathBuf {
        self.dir.join(file)
    }

    /// Opens the `history` table.
    pub fn history(&self) -> Result<(HistoryStore, TableReport), StoreError> {
        HistoryStore::open(&self.path(HISTORY_FILE), self.opts)
    }

    /// Opens the `bookmarks` table.
    pub fn bookmarks(&self) -> Result<(BookmarkStore, TableReport), StoreError> {
        BookmarkStore::open(&self.path(BOOKMARKS_FILE), self.opts)
    }

    /// Opens the `session` table.
    pub fn session(&self) -> Result<(SessionStore, TableReport), StoreError> {
        SessionStore::open(&self.path(SESSION_FILE), self.opts)
    }

    /// Reads the session stub (≤ 4 KiB).
    pub fn session_stub(&self) -> Result<Option<SessionStub>, StoreError> {
        crate::session::read_stub(&self.path(SESSION_STUB_FILE))
    }

    /// Writes the session stub atomically.
    pub fn write_session_stub(&self, stub: &SessionStub) -> Result<(), StoreError> {
        crate::session::write_stub(&self.path(SESSION_STUB_FILE), stub)
    }

    /// Opens the `cookies` table.
    pub fn cookies(&self) -> Result<(CookieStore, TableReport), StoreError> {
        CookieStore::open(&self.path(COOKIES_FILE), self.opts)
    }

    /// Opens the `hsts` table.
    pub fn hsts(&self) -> Result<(HstsStore, TableReport), StoreError> {
        HstsStore::open(&self.path(HSTS_FILE), self.opts)
    }

    /// Opens the `downloads` table.
    pub fn downloads(&self) -> Result<(DownloadStore, TableReport), StoreError> {
        DownloadStore::open(&self.path(DOWNLOADS_FILE), self.opts)
    }

    /// Opens the `settings` table.
    pub fn settings(&self) -> Result<(SettingsStore, TableReport), StoreError> {
        SettingsStore::open(&self.path(SETTINGS_FILE), self.opts)
    }
}
