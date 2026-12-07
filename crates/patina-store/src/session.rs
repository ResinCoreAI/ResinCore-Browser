//! Table `session` (design §10): the journal of open tabs for session restore, plus the small
//! session stub file read before the first frame.
//!
//! Each tab is one `Tab` record (order, pinned, current index, entry count) and one `Entry`
//! record per session-history entry (URL, title, scroll position, form state; at most 50 per
//! tab). Splitting entries into their own records keeps every record far under the 1 MiB cap
//! however long the URLs and form states are, and makes the common update (scroll position or
//! form state of the current entry) a small write.
//!
//! A batch is one `write`, but a crash can keep a prefix of it, so reads are tolerant: entries
//! past a tab's count are ignored, a missing entry is skipped, and entries of a tab with no
//! `Tab` record are ignored ([`SessionStore::prune`] deletes them).

use std::io::{Read, Write};
use std::path::Path;

use crate::codec::{Reader, Writer, clip_str};
use crate::log::{self, FRAME_OVERHEAD, HEADER_LEN, LogOptions, MAX_PAYLOAD, Records};
use crate::table::{Op, Schema, Table, TableReport, TableStats};
use crate::{MAX_TITLE_BYTES, MAX_URL_BYTES, StoreError};

/// Most session-history entries per tab (design §10).
pub const MAX_ENTRIES_PER_TAB: usize = 50;
/// Most tabs.
pub const MAX_TABS: usize = 1000;
/// Largest form state of one entry (opaque bytes encoded by the caller).
pub const MAX_FORM_STATE_BYTES: usize = 256 * 1024;
/// Largest session stub file (design §10: 4 KiB).
pub const MAX_STUB_BYTES: usize = 4096;

/// One session-history entry of a tab.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionEntry {
    /// URL.
    pub url: String,
    /// Title (clipped to [`MAX_TITLE_BYTES`]).
    pub title: String,
    /// Horizontal scroll offset, 1/64 px.
    pub scroll_x: i32,
    /// Vertical scroll offset, 1/64 px.
    pub scroll_y: i32,
    /// Form state as encoded by the browser (`FormState` of design §4); the store does not
    /// look inside. Never holds passwords (the renderer leaves them out).
    pub form_state: Vec<u8>,
}

/// A tab as saved and restored.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TabSnapshot {
    /// Tab id (stable for the tab's life).
    pub id: u64,
    /// Position in the tab strip (sort key).
    pub order: u32,
    /// Pinned.
    pub pinned: bool,
    /// Index of the current entry in `entries`.
    pub current: usize,
    /// Session history, oldest first (at most [`MAX_ENTRIES_PER_TAB`]).
    pub entries: Vec<SessionEntry>,
}

/// Key of a session record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SessionKey {
    /// Window-level state.
    Meta,
    /// A tab's state.
    Tab(u64),
    /// Entry `index` of tab `id`.
    Entry(u64, u8),
}

/// Tab-level fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabMeta {
    order: u32,
    pinned: bool,
    current: u8,
    count: u8,
}

/// Value of a session record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionValue {
    /// Window-level state: the selected tab.
    Meta(Option<u64>),
    /// Tab fields.
    Tab(TabMeta),
    /// One entry.
    Entry(SessionEntry),
}

/// Schema of the `session` table.
#[derive(Debug)]
pub struct SessionSchema;

const _: () = assert!(
    FRAME_OVERHEAD + 16 + 4 + MAX_URL_BYTES + 4 + MAX_TITLE_BYTES + 8 + 4 + MAX_FORM_STATE_BYTES
        <= MAX_PAYLOAD
);

fn encode_entry(e: &SessionEntry, w: &mut Writer) -> Result<(), StoreError> {
    w.str(&e.url, MAX_URL_BYTES, "url")?;
    w.str(
        clip_str(&e.title, MAX_TITLE_BYTES),
        MAX_TITLE_BYTES,
        "title",
    )?;
    w.i32(e.scroll_x);
    w.i32(e.scroll_y);
    w.bytes(&e.form_state, MAX_FORM_STATE_BYTES, "form state")
}

impl Schema for SessionSchema {
    const TAG: [u8; 4] = *b"sess";
    const MAX_ENTRIES: usize = 1 + MAX_TABS * (1 + MAX_ENTRIES_PER_TAB);
    type Key = SessionKey;
    type Value = SessionValue;

    fn encode_key(k: &SessionKey, w: &mut Writer) -> Result<(), StoreError> {
        match *k {
            SessionKey::Meta => w.u8(0),
            SessionKey::Tab(id) => {
                w.u8(1);
                w.u64(id);
            }
            SessionKey::Entry(id, i) => {
                w.u8(2);
                w.u64(id);
                w.u8(i);
            }
        }
        Ok(())
    }
    fn decode_key(r: &mut Reader<'_>) -> Result<SessionKey, StoreError> {
        match r.u8()? {
            0 => Ok(SessionKey::Meta),
            1 => Ok(SessionKey::Tab(r.u64()?)),
            2 => {
                let id = r.u64()?;
                let i = r.u8()?;
                if usize::from(i) >= MAX_ENTRIES_PER_TAB {
                    return Err(StoreError::Malformed("session entry index"));
                }
                Ok(SessionKey::Entry(id, i))
            }
            _ => Err(StoreError::Malformed("session key")),
        }
    }
    fn encode_value(v: &SessionValue, w: &mut Writer) -> Result<(), StoreError> {
        match v {
            SessionValue::Meta(sel) => {
                w.u8(0);
                w.opt_u64(*sel);
            }
            SessionValue::Tab(t) => {
                w.u8(1);
                w.u32(t.order);
                w.bool(t.pinned);
                w.u8(t.current);
                w.u8(t.count);
            }
            SessionValue::Entry(e) => {
                w.u8(2);
                encode_entry(e, w)?;
            }
        }
        Ok(())
    }
    fn decode_value(r: &mut Reader<'_>) -> Result<SessionValue, StoreError> {
        match r.u8()? {
            0 => Ok(SessionValue::Meta(r.opt_u64()?)),
            1 => {
                let order = r.u32()?;
                let pinned = r.bool()?;
                let current = r.u8()?;
                let count = r.u8()?;
                if usize::from(count) > MAX_ENTRIES_PER_TAB {
                    return Err(StoreError::Malformed("session entry count"));
                }
                Ok(SessionValue::Tab(TabMeta {
                    order,
                    pinned,
                    current,
                    count,
                }))
            }
            2 => Ok(SessionValue::Entry(SessionEntry {
                url: r.str(MAX_URL_BYTES)?,
                title: r.str(MAX_TITLE_BYTES)?,
                scroll_x: r.i32()?,
                scroll_y: r.i32()?,
                form_state: r.bytes(MAX_FORM_STATE_BYTES)?,
            })),
            _ => Err(StoreError::Malformed("session value")),
        }
    }
}

/// The session table.
#[derive(Debug)]
pub struct SessionStore {
    table: Table<SessionSchema>,
}

fn entry_index(i: usize) -> Result<u8, StoreError> {
    u8::try_from(i)
        .ok()
        .filter(|&i| usize::from(i) < MAX_ENTRIES_PER_TAB)
        .ok_or(StoreError::ValueTooLarge("session entries"))
}

impl SessionStore {
    /// Opens the table file at `path`.
    pub fn open(path: &Path, opts: LogOptions) -> Result<(SessionStore, TableReport), StoreError> {
        let (table, report) = Table::open(path, opts)?;
        Ok((SessionStore { table }, report))
    }

    fn tab_meta(&self, id: u64) -> Option<TabMeta> {
        match self.table.get(&SessionKey::Tab(id)) {
            Some(SessionValue::Tab(t)) => Some(*t),
            _ => None,
        }
    }

    /// Saves a whole tab (new tab, navigation, history pruning) in one write.
    pub fn put_tab(&mut self, tab: &TabSnapshot) -> Result<(), StoreError> {
        let count = tab.entries.len();
        if count > MAX_ENTRIES_PER_TAB {
            return Err(StoreError::ValueTooLarge("session entries"));
        }
        if self.tab_meta(tab.id).is_none() && self.tab_count() >= MAX_TABS {
            return Err(StoreError::TooManyEntries);
        }
        let count_u8 = u8::try_from(count).map_err(|_| StoreError::ValueTooLarge("entries"))?;
        let current = u8::try_from(tab.current.min(count.saturating_sub(1))).unwrap_or(0);
        let mut ops = Vec::with_capacity(count + 2);
        for (i, e) in tab.entries.iter().enumerate() {
            ops.push(Op::Put(
                SessionKey::Entry(tab.id, entry_index(i)?),
                SessionValue::Entry(e.clone()),
            ));
        }
        ops.push(Op::Put(
            SessionKey::Tab(tab.id),
            SessionValue::Tab(TabMeta {
                order: tab.order,
                pinned: tab.pinned,
                current,
                count: count_u8,
            }),
        ));
        for i in count_u8..MAX_ENTRIES_PER_TAB as u8 {
            let k = SessionKey::Entry(tab.id, i);
            if self.table.contains(&k) {
                ops.push(Op::Delete(k));
            }
        }
        self.table.write(ops)
    }

    /// Replaces one existing entry of a tab (scroll position or form state changed).
    pub fn update_entry(
        &mut self,
        tab: u64,
        index: usize,
        entry: &SessionEntry,
    ) -> Result<(), StoreError> {
        let meta = self.tab_meta(tab).ok_or(StoreError::NotFound)?;
        if index >= usize::from(meta.count) {
            return Err(StoreError::NotFound);
        }
        self.table.put(
            SessionKey::Entry(tab, entry_index(index)?),
            SessionValue::Entry(entry.clone()),
        )
    }

    /// Changes a tab's order, pinned flag and current entry without rewriting its entries.
    pub fn set_tab_state(
        &mut self,
        tab: u64,
        order: u32,
        pinned: bool,
        current: usize,
    ) -> Result<(), StoreError> {
        let meta = self.tab_meta(tab).ok_or(StoreError::NotFound)?;
        let current =
            u8::try_from(current.min(usize::from(meta.count).saturating_sub(1))).unwrap_or(0);
        self.table.put(
            SessionKey::Tab(tab),
            SessionValue::Tab(TabMeta {
                order,
                pinned,
                current,
                ..meta
            }),
        )
    }

    /// Removes a tab and its entries.
    pub fn remove_tab(&mut self, tab: u64) -> Result<(), StoreError> {
        let mut ops = vec![Op::Delete(SessionKey::Tab(tab))];
        for i in 0..MAX_ENTRIES_PER_TAB as u8 {
            let k = SessionKey::Entry(tab, i);
            if self.table.contains(&k) {
                ops.push(Op::Delete(k));
            }
        }
        self.table.write(ops)
    }

    /// Sets the selected tab.
    pub fn set_selected(&mut self, tab: Option<u64>) -> Result<(), StoreError> {
        if self.selected() == tab && self.table.contains(&SessionKey::Meta) {
            return Ok(());
        }
        self.table.put(SessionKey::Meta, SessionValue::Meta(tab))
    }

    /// The selected tab.
    pub fn selected(&self) -> Option<u64> {
        match self.table.get(&SessionKey::Meta) {
            Some(SessionValue::Meta(sel)) => *sel,
            _ => None,
        }
    }

    /// Number of tabs.
    pub fn tab_count(&self) -> usize {
        self.table
            .iter()
            .filter(|(k, _)| matches!(k, SessionKey::Tab(_)))
            .count()
    }

    /// Every tab to restore, sorted by order (then id). Entries a crash left out are skipped
    /// and the current index is kept in range.
    pub fn tabs(&self) -> Vec<TabSnapshot> {
        let mut tabs: Vec<TabSnapshot> = Vec::new();
        for (k, v) in self.table.iter() {
            let (SessionKey::Tab(id), SessionValue::Tab(meta)) = (k, v) else {
                continue;
            };
            let mut entries = Vec::with_capacity(usize::from(meta.count));
            let mut current = 0;
            for i in 0..meta.count {
                if let Some(SessionValue::Entry(e)) = self.table.get(&SessionKey::Entry(*id, i)) {
                    if i <= meta.current {
                        current = entries.len();
                    }
                    entries.push(e.clone());
                }
            }
            tabs.push(TabSnapshot {
                id: *id,
                order: meta.order,
                pinned: meta.pinned,
                current,
                entries,
            });
        }
        tabs.sort_by_key(|t| (t.order, t.id));
        tabs
    }

    /// Deletes records no tab refers to (entries of removed tabs, entries past a tab's
    /// count, records of the wrong shape). Returns how many were deleted.
    pub fn prune(&mut self) -> Result<usize, StoreError> {
        let metas: std::collections::HashMap<u64, TabMeta> = self
            .table
            .iter()
            .filter_map(|(k, v)| match (k, v) {
                (SessionKey::Tab(id), SessionValue::Tab(m)) => Some((*id, *m)),
                _ => None,
            })
            .collect();
        self.table.remove_where(|k, v| match (k, v) {
            (SessionKey::Meta, SessionValue::Meta(_)) => false,
            (SessionKey::Tab(_), SessionValue::Tab(_)) => false,
            (SessionKey::Entry(id, i), SessionValue::Entry(_)) => {
                metas.get(id).is_none_or(|m| *i >= m.count)
            }
            _ => true,
        })
    }

    /// Removes everything.
    pub fn clear(&mut self) -> Result<(), StoreError> {
        self.table.clear()
    }

    /// Size counters.
    pub fn stats(&self) -> TableStats {
        self.table.stats()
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

/// What the browser may read before its first frame (design §10: ≤ 4 KiB): enough to show
/// the selected tab's address and title and the number of tabs while the full session loads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionStub {
    /// Number of tabs in the session.
    pub tab_count: u32,
    /// URL of the selected tab.
    pub selected_url: String,
    /// Title of the selected tab.
    pub selected_title: String,
}

const STUB_TAG: [u8; 4] = *b"stub";
const STUB_KIND: u8 = 1;
const STUB_URL_BYTES: usize = 3 * 1024;
const STUB_TITLE_BYTES: usize = 512;

const _: () = assert!(
    HEADER_LEN + FRAME_OVERHEAD + 4 + 4 + STUB_URL_BYTES + 4 + STUB_TITLE_BYTES <= MAX_STUB_BYTES
);

/// Writes the stub to `path` atomically (temporary file, sync, rename). A selected URL longer
/// than 3 KiB is stored empty (the full session still has it); the title is clipped.
pub fn write_stub(path: &Path, stub: &SessionStub) -> Result<(), StoreError> {
    let mut w = Writer::new();
    w.u32(stub.tab_count);
    let url = if stub.selected_url.len() <= STUB_URL_BYTES {
        stub.selected_url.as_str()
    } else {
        ""
    };
    w.str(url, STUB_URL_BYTES, "stub url")?;
    w.str(
        clip_str(&stub.selected_title, STUB_TITLE_BYTES),
        STUB_TITLE_BYTES,
        "stub title",
    )?;
    let mut out = log::header(STUB_TAG).to_vec();
    log::encode_frame(&mut out, STUB_KIND, w.as_bytes())?;
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = log::tmp_path(path);
    let written = (|| -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&out)?;
        f.sync_all()
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// Decodes a stub file's bytes; `None` if they are not a complete, valid stub.
pub fn decode_stub(data: &[u8]) -> Option<SessionStub> {
    if data.len() > MAX_STUB_BYTES || log::check_header(data, STUB_TAG) != log::HeaderCheck::Valid {
        return None;
    }
    let rec = Records::new(data, HEADER_LEN).next()?;
    if rec.kind != STUB_KIND {
        return None;
    }
    let mut r = Reader::new(rec.payload);
    let stub = SessionStub {
        tab_count: r.u32().ok()?,
        selected_url: r.str(STUB_URL_BYTES).ok()?,
        selected_title: r.str(STUB_TITLE_BYTES).ok()?,
    };
    r.finish().ok()?;
    Some(stub)
}

/// Reads the stub at `path`, reading at most 4 KiB. `Ok(None)` if there is no stub or it is
/// damaged (the browser then waits for the full session).
pub fn read_stub(path: &Path) -> Result<Option<SessionStub>, StoreError> {
    let f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut data = Vec::with_capacity(MAX_STUB_BYTES);
    f.take(MAX_STUB_BYTES as u64 + 1).read_to_end(&mut data)?;
    Ok(decode_stub(&data))
}
