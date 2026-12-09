//! The user profile (design §10): history, bookmarks, downloads, the session journal and
//! settings. [`Profile::open`] keeps them in `resincore-store` tables of a directory (crash-safe:
//! every write is one appended record); [`Profile::ephemeral`] keeps them in memory and loses
//! them at exit. Every table is bounded: the stores by their own caps, the memory tables by
//! the `MAX_MEMORY_*` caps here.
//!
//! History and bookmarks are opened on first use, which comes after the first frame (design
//! §10); settings, the download list and the session stub (≤ 4 KiB: the number of tabs and the
//! selected tab's address and title) are read by `open`; the session journal itself by
//! [`Profile::load_session`], which the browser calls after the first frame.
//! Persistence errors never stop the browser: a failed write is counted
//! ([`Profile::write_errors`]) and the browser goes on.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use resincore_store::StoreError;
use resincore_store::bookmarks::{BookmarkKind, BookmarkStore, ROOT};
use resincore_store::downloads::{DownloadRecord, DownloadStore};
use resincore_store::history::HistoryStore;
use resincore_store::session::{SessionStore, SessionStub, TabSnapshot};
use resincore_store::settings::{SettingValue, SettingsStore};

/// Most URLs an ephemeral profile's history keeps (the least recently visited go first).
pub const MAX_MEMORY_HISTORY: usize = 5_000;
/// Most bookmarks an ephemeral profile keeps.
pub const MAX_MEMORY_BOOKMARKS: usize = 5_000;
/// Most downloads an ephemeral profile lists (the oldest finished go first).
pub const MAX_MEMORY_DOWNLOADS: usize = 500;
/// Most settings an ephemeral profile keeps.
const MAX_MEMORY_SETTINGS: usize = 256;
/// Most history entries looked at for one address-bar suggestion list.
const SUGGEST_SCAN: usize = 256;
/// Folder of an opened profile that downloads are written to.
pub const DOWNLOADS_SUBDIR: &str = "Downloads";

/// One visited URL, for the history page and suggestions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Visited {
    /// URL.
    pub url: String,
    /// Last known title ("" if none).
    pub title: String,
    /// Last visit, Unix ms.
    pub last_visit_ms: i64,
    /// Number of visits.
    pub visit_count: u32,
}

/// One bookmark, for the bookmarks page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BookmarkItem {
    /// Id.
    pub id: u64,
    /// URL.
    pub url: String,
    /// Title.
    pub title: String,
}

/// A table opened on first use.
#[derive(Debug)]
enum Lazy<T> {
    NotOpened,
    Open(T),
    /// Opening failed: the profile goes on without the table.
    Failed,
}

#[derive(Debug)]
struct Disk {
    dir: PathBuf,
    files: resincore_store::profile::Profile,
    settings: Option<SettingsStore>,
    /// The session stub as `open` found it.
    stub: Option<SessionStub>,
    session: Lazy<SessionStore>,
    downloads: Option<DownloadStore>,
    history: Lazy<HistoryStore>,
    bookmarks: Lazy<BookmarkStore>,
}

#[derive(Debug, Default)]
struct Memory {
    history: BTreeMap<String, Visited>,
    bookmarks: Vec<BookmarkItem>,
    next_bookmark: u64,
    downloads: Vec<DownloadRecord>,
    next_download: u64,
    settings: BTreeMap<String, SettingValue>,
}

/// The user profile (see the module docs).
#[derive(Debug)]
pub struct Profile {
    name: String,
    disk: Option<Disk>,
    mem: Memory,
    downloads_dir: Option<PathBuf>,
    write_errors: u64,
}

impl Default for Profile {
    fn default() -> Self {
        Profile::ephemeral()
    }
}

fn lower(s: &str) -> String {
    s.to_lowercase()
}

/// `url` without its scheme and a leading `www.` (what people type).
fn bare_url(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.strip_prefix("www.").unwrap_or(rest)
}

/// Whether address-bar text `typed` (lower case) is a prefix of the URL or title.
fn prefix_match(typed: &str, url: &str, title: &str) -> bool {
    let url = lower(url);
    url.starts_with(typed)
        || bare_url(&url).starts_with(typed)
        || url
            .split_once("://")
            .is_some_and(|(_, r)| r.starts_with(typed))
        || lower(title).starts_with(typed)
}

fn visited(e: resincore_store::history::HistoryEntry) -> Visited {
    Visited {
        url: e.url,
        title: e.title,
        last_visit_ms: e.last_visit_ms,
        visit_count: e.visit_count,
    }
}

impl Profile {
    /// A profile that keeps everything in memory (nothing is written; no download folder).
    pub fn ephemeral() -> Profile {
        Profile {
            name: "ephemeral".into(),
            disk: None,
            mem: Memory {
                next_bookmark: 1,
                next_download: 1,
                ..Memory::default()
            },
            downloads_dir: None,
            write_errors: 0,
        }
    }

    /// The profile in directory `dir` (created if missing). Downloads go to its
    /// [`DOWNLOADS_SUBDIR`] folder until [`Profile::set_downloads_dir`] says otherwise.
    /// Downloads a crash left in progress are marked interrupted.
    pub fn open(dir: &Path) -> Result<Profile, StoreError> {
        std::fs::create_dir_all(dir)?;
        let files =
            resincore_store::profile::Profile::new(dir, resincore_store::LogOptions::default());
        let (settings, _) = files.settings()?;
        // A missing, short or damaged stub is no stub: the journal still has everything.
        let stub = files.session_stub().ok().flatten();
        let (mut downloads, _) = files.downloads()?;
        let _ = downloads.mark_interrupted(resincore_store::now_ms());
        let name = dir.file_name().map_or_else(
            || "profile".to_owned(),
            |n| n.to_string_lossy().into_owned(),
        );
        Ok(Profile {
            name,
            disk: Some(Disk {
                dir: dir.to_path_buf(),
                files,
                settings: Some(settings),
                stub,
                session: Lazy::NotOpened,
                downloads: Some(downloads),
                history: Lazy::NotOpened,
                bookmarks: Lazy::NotOpened,
            }),
            mem: Memory {
                next_bookmark: 1,
                next_download: 1,
                ..Memory::default()
            },
            downloads_dir: Some(dir.join(DOWNLOADS_SUBDIR)),
            write_errors: 0,
        })
    }

    /// Profile name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The directory, for a profile on disk.
    pub fn dir(&self) -> Option<&Path> {
        self.disk.as_ref().map(|d| d.dir.as_path())
    }

    /// Whether nothing outlives the browser.
    pub fn is_ephemeral(&self) -> bool {
        self.disk.is_none()
    }

    /// Where downloads are written (`None`: downloads fail).
    pub fn downloads_dir(&self) -> Option<&Path> {
        self.downloads_dir.as_deref()
    }

    /// Write downloads to `dir` (the user's downloads folder in the real browser).
    pub fn set_downloads_dir(&mut self, dir: PathBuf) {
        self.downloads_dir = Some(dir);
    }

    /// Writes that failed so far (the browser goes on without them).
    pub fn write_errors(&self) -> u64 {
        self.write_errors
    }

    fn note<T>(&mut self, r: Result<T, StoreError>) -> Option<T> {
        match r {
            Ok(v) => Some(v),
            Err(_) => {
                self.write_errors = self.write_errors.saturating_add(1);
                None
            }
        }
    }

    // ---- History -------------------------------------------------------------------

    fn history_store(&mut self) -> Option<&mut HistoryStore> {
        let disk = self.disk.as_mut()?;
        if let Lazy::NotOpened = disk.history {
            disk.history = match disk.files.history() {
                Ok((mut h, _)) => {
                    let _ = h.expire(resincore_store::now_ms());
                    Lazy::Open(h)
                }
                Err(_) => Lazy::Failed,
            };
        }
        match &mut disk.history {
            Lazy::Open(h) => Some(h),
            _ => None,
        }
    }

    /// Record a visit to `url` at `now_ms` (Unix ms); `title` if the page has one.
    pub(crate) fn record_visit(&mut self, url: &str, title: Option<&str>, now_ms: i64) {
        if self.disk.is_some() {
            let r = match self.history_store() {
                Some(h) => h.record_visit(url, title, now_ms),
                None => return,
            };
            self.note(r);
            return;
        }
        let mem = &mut self.mem.history;
        if !mem.contains_key(url) && mem.len() >= MAX_MEMORY_HISTORY {
            let oldest = mem
                .values()
                .min_by_key(|v| v.last_visit_ms)
                .map(|v| v.url.clone());
            if let Some(k) = oldest {
                mem.remove(&k);
            }
        }
        let e = mem.entry(url.to_owned()).or_insert_with(|| Visited {
            url: url.to_owned(),
            title: String::new(),
            last_visit_ms: now_ms,
            visit_count: 0,
        });
        e.visit_count = e.visit_count.saturating_add(1);
        e.last_visit_ms = e.last_visit_ms.max(now_ms);
        if let Some(t) = title {
            e.title = t.chars().take(1024).collect();
        }
    }

    /// The title of `url`'s history entry arrived.
    pub(crate) fn set_history_title(&mut self, url: &str, title: &str) {
        if self.disk.is_some() {
            let r = match self.history_store() {
                Some(h) => h.set_title(url, title),
                None => return,
            };
            self.note(r);
            return;
        }
        if let Some(e) = self.mem.history.get_mut(url) {
            e.title = title.chars().take(1024).collect();
        }
    }

    /// The `limit` most recently visited URLs, newest first.
    pub fn recent_history(&mut self, limit: usize) -> Vec<Visited> {
        if self.disk.is_some() {
            return self
                .history_store()
                .map(|h| h.recent(limit).into_iter().map(visited).collect())
                .unwrap_or_default();
        }
        let mut all: Vec<Visited> = self.mem.history.values().cloned().collect();
        all.sort_by(|a, b| {
            b.last_visit_ms
                .cmp(&a.last_visit_ms)
                .then_with(|| a.url.cmp(&b.url))
        });
        all.truncate(limit);
        all
    }

    /// Address-bar suggestions for `typed`: visited URLs whose address (with or without its
    /// scheme and `www.`) or title starts with the text, most visited first, at most `limit`.
    pub fn suggest(&mut self, typed: &str, limit: usize) -> Vec<Visited> {
        let typed = typed.trim();
        if typed.is_empty() || limit == 0 {
            return Vec::new();
        }
        let needle = lower(typed);
        // Substring matches are a superset of prefix matches; the store ranks them.
        let candidates: Vec<Visited> = if self.disk.is_some() {
            self.history_store()
                .map(|h| {
                    h.search(typed, SUGGEST_SCAN)
                        .into_iter()
                        .map(visited)
                        .collect()
                })
                .unwrap_or_default()
        } else {
            let mut v: Vec<Visited> = self
                .mem
                .history
                .values()
                .filter(|e| prefix_match(&needle, &e.url, &e.title))
                .cloned()
                .collect();
            v.sort_by(|a, b| {
                b.visit_count
                    .cmp(&a.visit_count)
                    .then(b.last_visit_ms.cmp(&a.last_visit_ms))
                    .then_with(|| a.url.cmp(&b.url))
            });
            v
        };
        candidates
            .into_iter()
            .filter(|e| prefix_match(&needle, &e.url, &e.title))
            .take(limit)
            .collect()
    }

    // ---- Bookmarks -----------------------------------------------------------------

    fn bookmark_store(&mut self) -> Option<&mut BookmarkStore> {
        let disk = self.disk.as_mut()?;
        if let Lazy::NotOpened = disk.bookmarks {
            disk.bookmarks = match disk.files.bookmarks() {
                Ok((b, _)) => Lazy::Open(b),
                Err(_) => Lazy::Failed,
            };
        }
        match &mut disk.bookmarks {
            Lazy::Open(b) => Some(b),
            _ => None,
        }
    }

    /// Whether `url` is bookmarked.
    pub fn is_bookmarked(&mut self, url: &str) -> bool {
        if self.disk.is_some() {
            return self
                .bookmark_store()
                .is_some_and(|b| !b.find_url(url).is_empty());
        }
        self.mem.bookmarks.iter().any(|b| b.url == url)
    }

    /// Bookmark `url` at the end of the top folder.
    pub(crate) fn add_bookmark(&mut self, url: &str, title: &str, now_ms: i64) {
        if self.disk.is_some() {
            let r = match self.bookmark_store() {
                Some(b) => b.add_url(ROOT, None, title, url, now_ms),
                None => return,
            };
            self.note(r);
            return;
        }
        if self.mem.bookmarks.len() >= MAX_MEMORY_BOOKMARKS {
            return;
        }
        let id = self.mem.next_bookmark;
        self.mem.next_bookmark = id.saturating_add(1);
        self.mem.bookmarks.push(BookmarkItem {
            id,
            url: url.to_owned(),
            title: title.chars().take(1024).collect(),
        });
    }

    /// Remove every bookmark of `url`.
    pub(crate) fn remove_bookmarks(&mut self, url: &str) {
        if self.disk.is_some() {
            let ids: Vec<u64> = match self.bookmark_store() {
                Some(b) => b.find_url(url).iter().map(|b| b.id).collect(),
                None => return,
            };
            for id in ids {
                let r = match self.bookmark_store() {
                    Some(b) => b.remove(id),
                    None => return,
                };
                self.note(r);
            }
            return;
        }
        self.mem.bookmarks.retain(|b| b.url != url);
    }

    /// The URL bookmarks of the top folder, in order, at most `limit`.
    pub fn bookmarks(&mut self, limit: usize) -> Vec<BookmarkItem> {
        if self.disk.is_some() {
            return self
                .bookmark_store()
                .map(|b| {
                    b.children(ROOT)
                        .into_iter()
                        .filter_map(|b| match b.kind {
                            BookmarkKind::Url(url) => Some(BookmarkItem {
                                id: b.id,
                                url,
                                title: b.title,
                            }),
                            BookmarkKind::Folder => None,
                        })
                        .take(limit)
                        .collect()
                })
                .unwrap_or_default();
        }
        self.mem.bookmarks.iter().take(limit).cloned().collect()
    }

    // ---- Downloads -----------------------------------------------------------------

    /// Add a download to the list; returns its id (0 if it could not be stored).
    pub(crate) fn add_download(&mut self, rec: &DownloadRecord) -> u64 {
        if let Some(disk) = self.disk.as_mut() {
            let r = match disk.downloads.as_mut() {
                Some(d) => d.add(rec),
                None => return 0,
            };
            return self.note(r).unwrap_or(0);
        }
        let list = &mut self.mem.downloads;
        if list.len() >= MAX_MEMORY_DOWNLOADS {
            let oldest = list
                .iter()
                .enumerate()
                .filter(|(_, r)| r.state != resincore_store::downloads::DownloadState::InProgress)
                .min_by_key(|(_, r)| (r.started_ms, r.id))
                .map(|(i, _)| i);
            match oldest {
                Some(i) => {
                    list.remove(i);
                }
                None => return 0,
            }
        }
        let id = self.mem.next_download;
        self.mem.next_download = id.saturating_add(1);
        list.push(DownloadRecord { id, ..rec.clone() });
        id
    }

    /// Store a download's new state (`rec.id` from [`Profile::add_download`]).
    pub(crate) fn update_download(&mut self, rec: &DownloadRecord) {
        if rec.id == 0 {
            return;
        }
        if let Some(disk) = self.disk.as_mut() {
            let r = match disk.downloads.as_mut() {
                Some(d) => d.update(rec),
                None => return,
            };
            self.note(r);
            return;
        }
        if let Some(r) = self.mem.downloads.iter_mut().find(|r| r.id == rec.id) {
            *r = rec.clone();
        }
    }

    /// Downloads, newest first, at most `limit`.
    pub fn downloads(&mut self, limit: usize) -> Vec<DownloadRecord> {
        if let Some(disk) = self.disk.as_ref() {
            let mut v = disk
                .downloads
                .as_ref()
                .map(DownloadStore::list)
                .unwrap_or_default();
            v.truncate(limit);
            return v;
        }
        let mut v = self.mem.downloads.clone();
        v.sort_by(|a, b| b.started_ms.cmp(&a.started_ms).then(b.id.cmp(&a.id)));
        v.truncate(limit);
        v
    }

    // ---- Session journal -----------------------------------------------------------

    /// The session stub `open` read (design §10: what the first frame may show of the last
    /// session), if the profile is on disk and had one.
    pub fn session_stub(&self) -> Option<&SessionStub> {
        self.disk.as_ref().and_then(|d| d.stub.as_ref())
    }

    /// Open the session journal (once; after the first frame). Returns whether it is open
    /// now; a journal that cannot be opened is left alone and the session is not kept.
    pub fn load_session(&mut self) -> bool {
        let Some(d) = self.disk.as_mut() else {
            return false;
        };
        if matches!(d.session, Lazy::NotOpened) {
            d.session = match d.files.session() {
                Ok((s, _)) => Lazy::Open(s),
                Err(_) => Lazy::Failed,
            };
        }
        matches!(d.session, Lazy::Open(_))
    }

    /// The open session journal.
    fn journal(&mut self) -> Option<&mut SessionStore> {
        match self.disk.as_mut().map(|d| &mut d.session) {
            Some(Lazy::Open(s)) => Some(s),
            _ => None,
        }
    }

    /// Whether this profile keeps a session journal and it is open (only profiles on disk do,
    /// after [`Profile::load_session`]).
    pub fn has_session(&self) -> bool {
        self.disk
            .as_ref()
            .is_some_and(|d| matches!(d.session, Lazy::Open(_)))
    }

    /// The journaled tabs in strip order and the selected tab's id (nothing before
    /// [`Profile::load_session`]).
    pub fn session(&self) -> (Vec<TabSnapshot>, Option<u64>) {
        match self.disk.as_ref().map(|d| &d.session) {
            Some(Lazy::Open(s)) => (s.tabs(), s.selected()),
            _ => (Vec::new(), None),
        }
    }

    /// Write the session stub (atomically; a failed write is counted).
    pub(crate) fn write_session_stub(&mut self, stub: &SessionStub) {
        let r = match self.disk.as_mut() {
            Some(d) => d
                .files
                .write_session_stub(stub)
                .map(|()| d.stub = Some(stub.clone())),
            None => return,
        };
        self.note(r);
    }

    /// Journal a tab (new or changed).
    pub(crate) fn put_session_tab(&mut self, tab: &TabSnapshot) {
        let r = match self.journal() {
            Some(s) => s.put_tab(tab),
            None => return,
        };
        self.note(r);
    }

    /// Remove a closed tab from the journal.
    pub(crate) fn remove_session_tab(&mut self, id: u64) {
        let r = match self.journal() {
            Some(s) => s.remove_tab(id),
            None => return,
        };
        self.note(r);
    }

    /// Journal the selected tab.
    pub(crate) fn set_session_selected(&mut self, id: Option<u64>) {
        let r = match self.journal() {
            Some(s) => s.set_selected(id),
            None => return,
        };
        self.note(r);
    }

    // ---- Settings ------------------------------------------------------------------

    /// An integer setting.
    pub fn setting_int(&self, name: &str) -> Option<i64> {
        match self.setting(name)? {
            SettingValue::Int(v) => Some(*v),
            _ => None,
        }
    }

    /// A text setting.
    pub fn setting_str(&self, name: &str) -> Option<&str> {
        match self.setting(name)? {
            SettingValue::Str(v) => Some(v.as_str()),
            _ => None,
        }
    }

    fn setting(&self, name: &str) -> Option<&SettingValue> {
        match self.disk.as_ref() {
            Some(d) => d.settings.as_ref()?.get(name),
            None => self.mem.settings.get(name),
        }
    }

    /// Set an integer setting.
    pub(crate) fn set_setting_int(&mut self, name: &str, value: i64) {
        self.set_setting(name, SettingValue::Int(value));
    }

    /// Set a text setting.
    pub(crate) fn set_setting_str(&mut self, name: &str, value: &str) {
        self.set_setting(name, SettingValue::Str(value.to_owned()));
    }

    fn set_setting(&mut self, name: &str, value: SettingValue) {
        if let Some(disk) = self.disk.as_mut() {
            let r = match disk.settings.as_mut() {
                Some(s) => s.set(name, value),
                None => return,
            };
            self.note(r);
            return;
        }
        if self.mem.settings.len() < MAX_MEMORY_SETTINGS || self.mem.settings.contains_key(name) {
            self.mem.settings.insert(name.to_owned(), value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_profile_is_bounded_and_suggests_prefixes() {
        let mut p = Profile::ephemeral();
        assert!(p.is_ephemeral());
        p.record_visit("https://www.example.com/a", Some("Example A"), 10);
        p.record_visit("https://example.com/a", None, 20);
        p.record_visit("https://other.test/", Some("Exam results"), 30);
        p.record_visit("https://other.test/", None, 40);
        let urls = |v: Vec<Visited>| v.into_iter().map(|e| e.url).collect::<Vec<_>>();
        // Most visited first; prefix of the bare URL or of the title.
        assert_eq!(
            urls(p.suggest("exa", 10)),
            [
                "https://other.test/",
                "https://example.com/a",
                "https://www.example.com/a"
            ]
        );
        assert_eq!(urls(p.suggest("xample", 10)), Vec::<String>::new());
        assert_eq!(urls(p.suggest("https://www.ex", 10)).len(), 1);
        assert_eq!(p.suggest("e", 1).len(), 1);
        for i in 0..MAX_MEMORY_HISTORY + 10 {
            p.record_visit(&format!("https://n{i}.test/"), None, 100 + i as i64);
        }
        assert_eq!(p.recent_history(usize::MAX).len(), MAX_MEMORY_HISTORY);
        assert_eq!(
            p.recent_history(1)[0].url,
            format!("https://n{}.test/", MAX_MEMORY_HISTORY + 9)
        );
        p.add_bookmark("https://b.test/", "B", 1);
        assert!(p.is_bookmarked("https://b.test/"));
        p.remove_bookmarks("https://b.test/");
        assert!(!p.is_bookmarked("https://b.test/"));
        p.set_setting_int("x", 5);
        assert_eq!(p.setting_int("x"), Some(5));
        p.set_setting_str("s", "text");
        assert_eq!(p.setting_str("s"), Some("text"));
        assert_eq!(p.setting_int("s"), None);
        assert_eq!(p.setting_str("x"), None);
    }
}
