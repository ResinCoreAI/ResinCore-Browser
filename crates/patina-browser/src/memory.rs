//! Shared memory of one renderer channel (design §4.4, §12.4), as process memory.
//!
//! Wave A runs the renderer in the browser process, so a "region" is a buffer behind an
//! `Arc<Mutex<..>>` that both ends hold, the way both processes map one OS section in wave B.
//! A [`ShmId`] is an index into the channel's own table, so one renderer never names another
//! renderer's regions. Two kinds of region exist: tile buffers ([`TILE_PIXELS`] pixels, kept
//! for the life of the channel) and one-shot byte regions for bodies larger than
//! [`patina_ipc::MAX_INLINE_BYTES`] (the receiver takes them, which frees them).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use patina_ipc::types::ShmId;
use patina_render::host::{HostMemory, TILE_PIXELS};

/// Most tile regions in one channel (design §4.4: 64 per renderer).
pub const MAX_TILE_REGIONS: usize = patina_ipc::renderer::MAX_TILES;
/// Most bytes held in one-shot regions of one channel at once.
pub const MAX_BLOB_BYTES: usize = 64 << 20;

enum Region {
    Tile(Vec<u32>),
    Blob(Vec<u8>),
}

#[derive(Default)]
struct Regions {
    next: u32,
    map: BTreeMap<u32, Region>,
    tiles: usize,
    blob_bytes: usize,
}

impl Regions {
    fn insert(&mut self, region: Region) -> Option<ShmId> {
        // Ids are never reused while a region with the same id lives.
        for _ in 0..=self.map.len() {
            let id = self.next;
            self.next = self.next.wrapping_add(1);
            if let std::collections::btree_map::Entry::Vacant(e) = self.map.entry(id) {
                e.insert(region);
                return Some(ShmId(id));
            }
        }
        None
    }
}

/// The regions of one channel. Cloning gives another handle to the same regions.
#[derive(Clone, Default)]
pub struct SharedMemory(Arc<Mutex<Regions>>);

impl std::fmt::Debug for SharedMemory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let r = self.lock();
        f.debug_struct("SharedMemory")
            .field("tiles", &r.tiles)
            .field("blob_bytes", &r.blob_bytes)
            .finish()
    }
}

impl PartialEq for SharedMemory {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl SharedMemory {
    /// Empty regions.
    pub fn new() -> SharedMemory {
        SharedMemory::default()
    }

    fn lock(&self) -> MutexGuard<'_, Regions> {
        // A panic while holding the lock leaves plain buffers behind; they are still usable.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new tile region (transparent), or `None` past [`MAX_TILE_REGIONS`].
    pub fn alloc_tile(&self) -> Option<ShmId> {
        let mut r = self.lock();
        if r.tiles >= MAX_TILE_REGIONS {
            return None;
        }
        let id = r.insert(Region::Tile(vec![0; TILE_PIXELS]))?;
        r.tiles += 1;
        Some(id)
    }

    /// Run `f` on the pixels of tile region `shm`.
    pub fn with_tile<R>(&self, shm: ShmId, f: impl FnOnce(&[u32]) -> R) -> Option<R> {
        let r = self.lock();
        match r.map.get(&shm.0) {
            Some(Region::Tile(p)) => Some(f(p)),
            _ => None,
        }
    }

    /// Put `bytes` in a new one-shot region.
    pub fn put_blob(&self, bytes: &[u8]) -> Option<ShmId> {
        let mut r = self.lock();
        if r.blob_bytes.saturating_add(bytes.len()) > MAX_BLOB_BYTES {
            return None;
        }
        let id = r.insert(Region::Blob(bytes.to_vec()))?;
        r.blob_bytes += bytes.len();
        Some(id)
    }

    /// Take (and free) one-shot region `shm`, at most `len` bytes of it.
    pub fn take_blob(&self, shm: ShmId, len: u32) -> Option<Vec<u8>> {
        let mut r = self.lock();
        if !matches!(r.map.get(&shm.0), Some(Region::Blob(_))) {
            return None;
        }
        let Some(Region::Blob(mut b)) = r.map.remove(&shm.0) else {
            return None;
        };
        r.blob_bytes = r.blob_bytes.saturating_sub(b.len());
        b.truncate(len as usize);
        Some(b)
    }

    /// Number of tile regions.
    pub fn tile_count(&self) -> usize {
        self.lock().tiles
    }
}

impl HostMemory for SharedMemory {
    fn write_tile(&self, shm: ShmId, pixels: &[u32]) -> bool {
        let mut r = self.lock();
        match r.map.get_mut(&shm.0) {
            Some(Region::Tile(p)) if pixels.len() == p.len() => {
                p.copy_from_slice(pixels);
                true
            }
            _ => false,
        }
    }

    fn take_bytes(&self, shm: ShmId, len: u32) -> Option<Vec<u8>> {
        self.take_blob(shm, len)
    }

    fn put_bytes(&self, bytes: &[u8]) -> Option<ShmId> {
        self.put_blob(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_and_blobs() {
        let m = SharedMemory::new();
        let t = m.alloc_tile().expect("tile");
        let px = vec![0xFF11_2233; TILE_PIXELS];
        assert!(m.write_tile(t, &px));
        assert!(!m.write_tile(t, &px[..10]));
        assert_eq!(m.with_tile(t, |p| p[5]), Some(0xFF11_2233));
        let b = m.put_blob(b"hello").expect("blob");
        assert!(!m.write_tile(b, &px), "a blob is not a tile");
        assert_eq!(m.take_blob(t, 4), None, "a tile is not a blob");
        assert_eq!(m.take_blob(b, 4).as_deref(), Some(&b"hell"[..]));
        assert_eq!(m.take_blob(b, 4), None, "one-shot");
        for _ in 1..MAX_TILE_REGIONS {
            assert!(m.alloc_tile().is_some());
        }
        assert!(m.alloc_tile().is_none());
        assert!(m.put_blob(&vec![0; MAX_BLOB_BYTES + 1]).is_none());
    }
}
