//! Table `bookmarks` (design §10): a tree of folders and URL bookmarks.
//!
//! One record per node: parent id, position among its siblings, title, kind. The root folder
//! has id [`ROOT`] and no record. Tree operations walk iteratively with a depth cap, so a
//! damaged file with a cycle or an over-deep chain cannot loop or recurse: nodes whose parent
//! is missing, not a folder, or not reachable from the root within the cap are listed under
//! the root.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::codec::{Reader, Writer, clip_str};
use crate::log::{FRAME_OVERHEAD, LogOptions, MAX_PAYLOAD};
use crate::table::{Op, Schema, Table, TableReport, TableStats};
use crate::{MAX_TITLE_BYTES, MAX_URL_BYTES, StoreError};

/// Id of the root folder (never stored).
pub const ROOT: u64 = 0;
/// Most nodes.
pub const MAX_ENTRIES: usize = 100_000;
/// Deepest folder nesting (the root is depth 0).
pub const MAX_DEPTH: usize = 32;

/// What a node is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BookmarkKind {
    /// A folder.
    Folder,
    /// A bookmark of this URL.
    Url(String),
}

/// One node of the tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bookmark {
    /// Id (never [`ROOT`]).
    pub id: u64,
    /// Parent folder id.
    pub parent: u64,
    /// Sort key among siblings.
    pub position: u32,
    /// Title (clipped to [`MAX_TITLE_BYTES`]).
    pub title: String,
    /// Folder or URL.
    pub kind: BookmarkKind,
    /// When it was added, Unix ms.
    pub added_ms: i64,
}

/// Stored part of a node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    parent: u64,
    position: u32,
    title: String,
    kind: BookmarkKind,
    added_ms: i64,
}

/// Schema of the `bookmarks` table.
#[derive(Debug)]
pub struct BookmarkSchema;

const _: () =
    assert!(FRAME_OVERHEAD + 8 + 12 + 4 + MAX_TITLE_BYTES + 5 + MAX_URL_BYTES + 8 <= MAX_PAYLOAD);

impl Schema for BookmarkSchema {
    const TAG: [u8; 4] = *b"bkmk";
    const MAX_ENTRIES: usize = MAX_ENTRIES;
    type Key = u64;
    type Value = Node;

    fn encode_key(k: &u64, w: &mut Writer) -> Result<(), StoreError> {
        w.u64(*k);
        Ok(())
    }
    fn decode_key(r: &mut Reader<'_>) -> Result<u64, StoreError> {
        match r.u64()? {
            ROOT => Err(StoreError::Malformed("bookmark id 0")),
            id => Ok(id),
        }
    }
    fn encode_value(v: &Node, w: &mut Writer) -> Result<(), StoreError> {
        w.u64(v.parent);
        w.u32(v.position);
        w.str(
            clip_str(&v.title, MAX_TITLE_BYTES),
            MAX_TITLE_BYTES,
            "title",
        )?;
        match &v.kind {
            BookmarkKind::Folder => w.u8(0),
            BookmarkKind::Url(u) => {
                w.u8(1);
                w.str(u, MAX_URL_BYTES, "url")?;
            }
        }
        w.i64(v.added_ms);
        Ok(())
    }
    fn decode_value(r: &mut Reader<'_>) -> Result<Node, StoreError> {
        let parent = r.u64()?;
        let position = r.u32()?;
        let title = r.str(MAX_TITLE_BYTES)?;
        let kind = match r.u8()? {
            0 => BookmarkKind::Folder,
            1 => BookmarkKind::Url(r.str(MAX_URL_BYTES)?),
            _ => return Err(StoreError::Malformed("bookmark kind")),
        };
        Ok(Node {
            parent,
            position,
            title,
            kind,
            added_ms: r.i64()?,
        })
    }
}

fn join(id: u64, n: &Node) -> Bookmark {
    Bookmark {
        id,
        parent: n.parent,
        position: n.position,
        title: n.title.clone(),
        kind: n.kind.clone(),
        added_ms: n.added_ms,
    }
}

/// The bookmark table.
#[derive(Debug)]
pub struct BookmarkStore {
    table: Table<BookmarkSchema>,
    next_id: u64,
}

impl BookmarkStore {
    /// Opens the table file at `path`.
    pub fn open(path: &Path, opts: LogOptions) -> Result<(BookmarkStore, TableReport), StoreError> {
        let (table, report) = Table::open(path, opts)?;
        let next_id = table
            .iter()
            .map(|(k, _)| *k)
            .max()
            .unwrap_or(ROOT)
            .saturating_add(1);
        Ok((BookmarkStore { table, next_id }, report))
    }

    /// The node with `id`.
    pub fn get(&self, id: u64) -> Option<Bookmark> {
        self.table.get(&id).map(|n| join(id, n))
    }

    /// Number of nodes (the root not counted).
    pub fn len(&self) -> usize {
        self.table.len()
    }

    /// True if there are no nodes.
    pub fn is_empty(&self) -> bool {
        self.table.is_empty()
    }

    fn is_folder(&self, id: u64) -> bool {
        id == ROOT || matches!(self.table.get(&id), Some(n) if n.kind == BookmarkKind::Folder)
    }

    /// Depth of `id` below the root (root = 0), or `None` if its parent chain is broken,
    /// cyclic or deeper than [`MAX_DEPTH`].
    fn depth(&self, id: u64) -> Option<usize> {
        let mut cur = id;
        for d in 0..=MAX_DEPTH {
            if cur == ROOT {
                return Some(d);
            }
            let n = self.table.get(&cur)?;
            if !self.is_folder(n.parent) {
                return None;
            }
            cur = n.parent;
        }
        None
    }

    /// The effective parent: the stored one if the node is reachable from the root, else the
    /// root.
    fn effective_parent(&self, id: u64, n: &Node) -> u64 {
        if self.depth(id).is_some() {
            n.parent
        } else {
            ROOT
        }
    }

    /// Children of folder `parent`, sorted by position (then id).
    pub fn children(&self, parent: u64) -> Vec<Bookmark> {
        let mut v: Vec<Bookmark> = self
            .table
            .iter()
            .filter(|(id, n)| self.effective_parent(**id, n) == parent)
            .map(|(id, n)| join(*id, n))
            .collect();
        v.sort_by_key(|b| (b.position, b.id));
        v
    }

    fn insert(
        &mut self,
        parent: u64,
        index: Option<usize>,
        title: &str,
        kind: BookmarkKind,
        now_ms: i64,
    ) -> Result<u64, StoreError> {
        if !self.is_folder(parent) {
            return Err(StoreError::NotFound);
        }
        let depth = self
            .depth(parent)
            .ok_or(StoreError::Invalid("broken parent"))?;
        if kind == BookmarkKind::Folder && depth + 1 > MAX_DEPTH {
            return Err(StoreError::Invalid("folders nested too deep"));
        }
        if let BookmarkKind::Url(u) = &kind {
            if u.len() > MAX_URL_BYTES {
                return Err(StoreError::ValueTooLarge("url"));
            }
        }
        let id = self.next_id;
        let node = Node {
            parent,
            position: 0,
            title: clip_str(title, MAX_TITLE_BYTES).to_owned(),
            kind,
            added_ms: now_ms,
        };
        let ops = self.place(id, node, parent, index);
        self.table.write(ops)?;
        self.next_id = self.next_id.saturating_add(1);
        Ok(id)
    }

    /// Builds the writes that put `node` (id `id`) at `index` among `parent`'s children and
    /// renumber the siblings 0, 1, 2, ...
    fn place(
        &self,
        id: u64,
        mut node: Node,
        parent: u64,
        index: Option<usize>,
    ) -> Vec<Op<u64, Node>> {
        let mut siblings: Vec<Bookmark> = self
            .children(parent)
            .into_iter()
            .filter(|b| b.id != id)
            .collect();
        let at = index.unwrap_or(siblings.len()).min(siblings.len());
        node.parent = parent;
        node.position = u32::try_from(at).unwrap_or(u32::MAX);
        let mut ops = vec![];
        for (i, b) in siblings.drain(..).enumerate() {
            let pos = if i < at { i } else { i + 1 };
            let pos = u32::try_from(pos).unwrap_or(u32::MAX);
            if b.position != pos || b.parent != parent {
                if let Some(n) = self.table.get(&b.id) {
                    let mut n = n.clone();
                    n.position = pos;
                    n.parent = parent;
                    ops.push(Op::Put(b.id, n));
                }
            }
        }
        ops.push(Op::Put(id, node));
        ops
    }

    /// Adds a folder at the end of `parent` (or at `index`); returns its id.
    pub fn add_folder(
        &mut self,
        parent: u64,
        index: Option<usize>,
        title: &str,
        now_ms: i64,
    ) -> Result<u64, StoreError> {
        self.insert(parent, index, title, BookmarkKind::Folder, now_ms)
    }

    /// Adds a URL bookmark at the end of `parent` (or at `index`); returns its id.
    pub fn add_url(
        &mut self,
        parent: u64,
        index: Option<usize>,
        title: &str,
        url: &str,
        now_ms: i64,
    ) -> Result<u64, StoreError> {
        self.insert(
            parent,
            index,
            title,
            BookmarkKind::Url(url.to_owned()),
            now_ms,
        )
    }

    /// Renames a node.
    pub fn set_title(&mut self, id: u64, title: &str) -> Result<(), StoreError> {
        let mut n = self.table.get(&id).ok_or(StoreError::NotFound)?.clone();
        n.title = clip_str(title, MAX_TITLE_BYTES).to_owned();
        self.table.put(id, n)
    }

    /// Changes a URL bookmark's URL.
    pub fn set_url(&mut self, id: u64, url: &str) -> Result<(), StoreError> {
        let mut n = self.table.get(&id).ok_or(StoreError::NotFound)?.clone();
        if n.kind == BookmarkKind::Folder {
            return Err(StoreError::Invalid("folder has no URL"));
        }
        if url.len() > MAX_URL_BYTES {
            return Err(StoreError::ValueTooLarge("url"));
        }
        n.kind = BookmarkKind::Url(url.to_owned());
        self.table.put(id, n)
    }

    /// Height of the subtree under `id` (0 for a leaf), bounded by the node count.
    fn subtree_height(&self, id: u64) -> usize {
        let kids = self.child_map();
        let mut height = 0;
        let mut level = vec![id];
        let mut seen = HashSet::new();
        while !level.is_empty() && height <= MAX_DEPTH {
            let mut next = Vec::new();
            for n in level {
                if !seen.insert(n) {
                    continue;
                }
                if let Some(c) = kids.get(&n) {
                    next.extend_from_slice(c);
                }
            }
            if next.is_empty() {
                break;
            }
            height += 1;
            level = next;
        }
        height
    }

    fn child_map(&self) -> HashMap<u64, Vec<u64>> {
        let mut kids: HashMap<u64, Vec<u64>> = HashMap::new();
        for (id, n) in self.table.iter() {
            kids.entry(self.effective_parent(*id, n))
                .or_default()
                .push(*id);
        }
        kids
    }

    /// Moves a node to `index` in folder `parent`. Refuses to move a folder into itself or
    /// one of its descendants, or to nest folders deeper than [`MAX_DEPTH`].
    pub fn move_to(
        &mut self,
        id: u64,
        parent: u64,
        index: Option<usize>,
    ) -> Result<(), StoreError> {
        let node = self.table.get(&id).ok_or(StoreError::NotFound)?.clone();
        if !self.is_folder(parent) {
            return Err(StoreError::NotFound);
        }
        // Walk up from the new parent: meeting `id` means a cycle.
        let mut cur = parent;
        for _ in 0..=MAX_DEPTH {
            if cur == ROOT {
                break;
            }
            if cur == id {
                return Err(StoreError::Invalid("move into own subtree"));
            }
            cur = self.table.get(&cur).map_or(ROOT, |n| n.parent);
        }
        let depth = self
            .depth(parent)
            .ok_or(StoreError::Invalid("broken parent"))?;
        if depth + 1 + self.subtree_height(id) > MAX_DEPTH {
            return Err(StoreError::Invalid("folders nested too deep"));
        }
        let ops = self.place(id, node, parent, index);
        self.table.write(ops)
    }

    /// Removes a node and, for a folder, everything under it. Returns the number removed.
    pub fn remove(&mut self, id: u64) -> Result<usize, StoreError> {
        if !self.table.contains(&id) {
            return Ok(0);
        }
        let kids = self.child_map();
        let mut doomed = Vec::new();
        let mut seen = HashSet::new();
        let mut stack = vec![id];
        while let Some(n) = stack.pop() {
            if !seen.insert(n) {
                continue;
            }
            doomed.push(n);
            if let Some(c) = kids.get(&n) {
                stack.extend_from_slice(c);
            }
        }
        let count = doomed.len();
        self.table
            .write(doomed.into_iter().map(Op::Delete).collect())?;
        Ok(count)
    }

    /// URL bookmarks whose URL is exactly `url` (for the star in the address bar).
    pub fn find_url(&self, url: &str) -> Vec<Bookmark> {
        let mut v: Vec<Bookmark> = self
            .table
            .iter()
            .filter(|(_, n)| matches!(&n.kind, BookmarkKind::Url(u) if u == url))
            .map(|(id, n)| join(*id, n))
            .collect();
        v.sort_by_key(|b| b.id);
        v
    }

    /// Removes everything.
    pub fn clear(&mut self) -> Result<(), StoreError> {
        self.table.clear()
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
