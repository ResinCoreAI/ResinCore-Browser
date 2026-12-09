//! Shared memory of renderer channels (design §4.4, §12.4, §13.1).
//!
//! In process (the harness and `--single-process`), [`SharedMemory::new`] makes a channel
//! whose "regions" are buffers behind an `Arc<Mutex<..>>` that both ends hold. A [`ShmId`] is
//! an index into the channel's own table, so one renderer never names another renderer's
//! regions. Two kinds of region exist: tile buffers ([`TILE_PIXELS`] pixels, kept for the life
//! of the channel) and one-shot byte regions for bodies larger than
//! [`resincore_ipc::MAX_INLINE_BYTES`] (the receiver takes them, which frees them).
//!
//! With renderer processes, [`TilePools`] gives each renderer process one OS shared-memory
//! section ([`POOL_BYTES`]: [`POOL_TILES`] tile buffers, slot `n` at byte `n * TILE_BYTES`),
//! passed to the process when it starts. The channels (tabs) of the process — one site — take
//! their tiles from that section, and a tile's [`ShmId`] is its slot number. Byte regions stay
//! in process memory on both sides: the platform passes handles only at spawn, so their bytes
//! cross the pipe just before the message that names them (`resincore_ipc::pipe` blobs).
//! [`ChildTiles`] and [`ChildMemory`] are the renderer process's side of the same layout.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::io;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use resincore_ipc::renderer::MAX_SELECTION;
use resincore_ipc::types::{RendererId, ShmId};
use resincore_platform::ShmMapping;
use resincore_render::host::{HostMemory, TILE_PIXELS};
use resincore_render::watch::ScriptWatch;

/// Most tile regions in one channel (the protocol's `MAX_TILES`).
pub const MAX_TILE_REGIONS: usize = resincore_ipc::renderer::MAX_TILES;
/// Most bytes held in one-shot regions of one channel at once.
pub const MAX_BLOB_BYTES: usize = 64 << 20;
/// Tile buffers in the section of one renderer process; its channels share them.
pub const POOL_TILES: usize = resincore_ipc::renderer::MAX_TILES;
/// Bytes of one tile buffer (256 × 256 premultiplied RGBA, 1,024 B per row, pixels as
/// little-endian `u32` `0xAARRGGBB`).
pub const TILE_BYTES: usize = TILE_PIXELS * 4;
/// Bytes of the section a renderer process gets: [`POOL_TILES`] × [`TILE_BYTES`] (48 MiB of
/// address space; pages are used only when a tile is drawn).
pub const POOL_BYTES: usize = POOL_TILES * TILE_BYTES;
/// Bytes after the tiles of a section for the control words (phase-4 design §10.4): the
/// renderer's busy count ([`ScriptWatch`]) at [`POOL_BYTES`], the browser's stop request
/// 64 bytes later.
pub const CONTROL_BYTES: usize = 4096;
/// Bytes of the section a renderer process gets.
pub const SECTION_BYTES: usize = POOL_BYTES + CONTROL_BYTES;
/// Offset of the busy count in a section.
const BUSY_AT: usize = POOL_BYTES;
/// Offset of the stop request in a section.
const STOP_AT: usize = POOL_BYTES + 64;
/// How often a renderer process copies its busy count out and the stop request in.
const WATCH_PERIOD: std::time::Duration = std::time::Duration::from_millis(20);
/// Renderer processes of a machine whose memory is not known (design §16.4; 8 GB → 12). The
/// cap in use is `MemoryPolicy::renderer_cap` ([`TilePools::process_cap`]).
pub const MAX_RENDERER_PROCESSES: usize = 12;
/// Most bytes one channel of a renderer process keeps in blobs waiting to be taken.
const MAX_CHILD_BLOB_BYTES: usize = 64 << 20;
/// Most blobs one channel of a renderer process keeps waiting to be taken.
const MAX_CHILD_BLOBS: usize = 256;
/// Most outgoing blobs (large selections) one channel of a renderer process keeps.
const MAX_CHILD_OUTGOING: usize = 16;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic while holding a lock leaves plain data behind; it is still usable.
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A little-endian `u32` from four bytes.
fn le_u32(c: &[u8]) -> u32 {
    u32::from_le_bytes(c.try_into().unwrap_or([0; 4]))
}

/// Byte offset of tile slot `slot` in a section, if it is one.
fn slot_offset(slot: u32) -> Option<usize> {
    let slot = usize::try_from(slot).ok()?;
    if slot < POOL_TILES {
        Some(slot * TILE_BYTES)
    } else {
        None
    }
}

/// Copy `pixels` into `bytes` as little-endian words.
fn pixels_to_bytes(pixels: &[u32], bytes: &mut Vec<u8>) {
    bytes.clear();
    bytes.reserve(pixels.len() * 4);
    for p in pixels {
        bytes.extend_from_slice(&p.to_le_bytes());
    }
}

/// The section of one renderer process, mapped in the browser.
struct TilePool {
    shm: resincore_platform::SharedMemory,
    /// The mapping and a scratch buffer for copies.
    view: Mutex<(ShmMapping, Vec<u8>)>,
    free: Mutex<Vec<u32>>,
}

impl TilePool {
    fn create() -> io::Result<TilePool> {
        let shm = resincore_platform::SharedMemory::create(SECTION_BYTES)?;
        let view = shm.map()?;
        let free: Vec<u32> = (0..POOL_TILES as u32).rev().collect();
        Ok(TilePool {
            shm,
            view: Mutex::new((view, Vec::new())),
            free: Mutex::new(free),
        })
    }

    fn take(&self) -> Option<u32> {
        lock(&self.free).pop()
    }

    /// Slots handed out.
    fn in_use(&self) -> usize {
        POOL_TILES.saturating_sub(lock(&self.free).len())
    }

    fn give(&self, slot: u32) {
        let mut free = lock(&self.free);
        if slot_offset(slot).is_some() && !free.contains(&slot) {
            free.push(slot);
        }
    }

    /// Copy slot `slot` out (copy first: the renderer may be writing it).
    fn read(&self, slot: u32, out: &mut Vec<u32>) -> bool {
        let Some(at) = slot_offset(slot) else {
            return false;
        };
        let mut guard = lock(&self.view);
        let (view, bytes) = &mut *guard;
        bytes.resize(TILE_BYTES, 0);
        if view.read_at(at, bytes.as_mut_slice()).is_err() {
            return false;
        }
        out.clear();
        out.extend(bytes.chunks_exact(4).map(le_u32));
        true
    }

    /// The renderer process's busy count.
    fn busy_count(&self) -> u32 {
        let mut word = [0; 4];
        let guard = lock(&self.view);
        match guard.0.read_at(BUSY_AT, &mut word) {
            Ok(()) => u32::from_le_bytes(word),
            Err(_) => 0,
        }
    }

    /// Ask the renderer process to stop its script.
    fn request_stop(&self) {
        let mut guard = lock(&self.view);
        let _ = guard.0.write_at(STOP_AT, &1u32.to_le_bytes());
    }

    fn write(&self, slot: u32, pixels: &[u32]) -> bool {
        let Some(at) = slot_offset(slot) else {
            return false;
        };
        if pixels.len() != TILE_PIXELS {
            return false;
        }
        let mut guard = lock(&self.view);
        let (view, bytes) = &mut *guard;
        pixels_to_bytes(pixels, bytes);
        view.write_at(at, bytes.as_slice()).is_ok()
    }
}

enum Region {
    Tile(Vec<u32>),
    Blob(Vec<u8>),
    /// A tile buffer in the renderer process's section.
    Slot(u32),
}

#[derive(Default)]
struct Regions {
    next: u32,
    map: BTreeMap<u32, Region>,
    tiles: usize,
    blob_bytes: usize,
    /// Set when the tiles live in a renderer process's section.
    pool: Option<Arc<TilePool>>,
    /// Pixels of the last slot read.
    pixels: Vec<u32>,
    /// The renderer thread's busy count and stop flag (in process only).
    watch: Arc<ScriptWatch>,
}

impl Regions {
    fn insert(&mut self, region: Region) -> Option<ShmId> {
        // Slot ids are fixed by the section; other regions are numbered above them.
        let floor = if self.pool.is_some() {
            POOL_TILES as u32
        } else {
            0
        };
        // Ids are never reused while a region with the same id lives.
        for _ in 0..=self.map.len() {
            let id = self.next.max(floor);
            self.next = id.wrapping_add(1);
            if let Entry::Vacant(e) = self.map.entry(id) {
                e.insert(region);
                return Some(ShmId(id));
            }
        }
        None
    }
}

impl Drop for Regions {
    fn drop(&mut self) {
        // The channel is gone: its slots go back to the process's section.
        if let Some(pool) = &self.pool {
            for r in self.map.values() {
                if let Region::Slot(s) = r {
                    pool.give(*s);
                }
            }
        }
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
            .field("process_section", &r.pool.is_some())
            .finish()
    }
}

impl PartialEq for SharedMemory {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl SharedMemory {
    /// Empty regions in process memory.
    pub fn new() -> SharedMemory {
        SharedMemory::default()
    }

    /// Empty regions whose tiles come from a renderer process's section.
    fn with_pool(pool: Arc<TilePool>) -> SharedMemory {
        SharedMemory(Arc::new(Mutex::new(Regions {
            next: POOL_TILES as u32,
            map: BTreeMap::new(),
            tiles: 0,
            blob_bytes: 0,
            pool: Some(pool),
            pixels: Vec::new(),
            watch: Arc::default(),
        })))
    }

    fn lock(&self) -> MutexGuard<'_, Regions> {
        lock(&self.0)
    }

    /// A new tile region (transparent in process memory; whatever the slot held before in a
    /// process's section), or `None` past [`MAX_TILE_REGIONS`] or when the section is full.
    pub fn alloc_tile(&self) -> Option<ShmId> {
        let mut guard = self.lock();
        let r = &mut *guard;
        if r.tiles >= MAX_TILE_REGIONS {
            return None;
        }
        let id = match r.pool.clone() {
            None => r.insert(Region::Tile(vec![0; TILE_PIXELS]))?,
            Some(pool) => {
                let slot = pool.take()?;
                r.map.insert(slot, Region::Slot(slot));
                ShmId(slot)
            }
        };
        r.tiles += 1;
        Some(id)
    }

    /// Run `f` on the pixels of tile region `shm` (a copy, for a section slot).
    pub fn with_tile<R>(&self, shm: ShmId, f: impl FnOnce(&[u32]) -> R) -> Option<R> {
        let mut guard = self.lock();
        let r = &mut *guard;
        match r.map.get(&shm.0) {
            Some(Region::Tile(p)) => Some(f(p)),
            Some(Region::Slot(s)) => {
                let slot = *s;
                let pool = r.pool.as_ref()?;
                if !pool.read(slot, &mut r.pixels) {
                    return None;
                }
                Some(f(&r.pixels))
            }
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

    /// Whether the tiles live in a renderer process's section.
    pub fn in_process_section(&self) -> bool {
        self.lock().pool.is_some()
    }

    /// The renderer's busy count: odd while it handles a message ([`ScriptWatch`]).
    pub fn script_count(&self) -> u32 {
        let r = self.lock();
        match &r.pool {
            Some(pool) => pool.busy_count(),
            None => r.watch.count(),
        }
    }

    /// Press "stop script" for the renderer.
    pub fn stop_script(&self) {
        let r = self.lock();
        match &r.pool {
            Some(pool) => pool.request_stop(),
            None => r.watch.request_stop(),
        }
    }

    /// The watch a renderer thread of this channel updates (in process).
    pub fn script_watch(&self) -> Arc<ScriptWatch> {
        self.lock().watch.clone()
    }
}

impl HostMemory for SharedMemory {
    fn write_tile(&self, shm: ShmId, pixels: &[u32]) -> bool {
        let mut guard = self.lock();
        let r = &mut *guard;
        match r.map.get_mut(&shm.0) {
            Some(Region::Tile(p)) if pixels.len() == p.len() => {
                p.copy_from_slice(pixels);
                true
            }
            Some(Region::Slot(s)) => {
                let slot = *s;
                r.pool.as_ref().is_some_and(|pool| pool.write(slot, pixels))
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

    fn script_watch(&self) -> Option<Arc<ScriptWatch>> {
        let r = self.lock();
        r.pool.is_none().then(|| r.watch.clone())
    }
}

/// One renderer process as the pools know it.
struct Proc {
    /// The site its channels show; `None` for the spare not claimed yet.
    site: Option<String>,
    pool: Arc<TilePool>,
    dead: bool,
    channels: usize,
}

struct Pools {
    procs: BTreeMap<u32, Proc>,
    channels: BTreeMap<RendererId, (u32, SharedMemory)>,
    next: u32,
    /// Most renderer processes (design §16.5); the spare is kept only below it.
    cap: usize,
}

impl Default for Pools {
    fn default() -> Self {
        Pools {
            procs: BTreeMap::new(),
            channels: BTreeMap::new(),
            next: 0,
            cap: MAX_RENDERER_PROCESSES,
        }
    }
}

impl Pools {
    fn add(&mut self, proc: Proc) -> Option<u32> {
        for _ in 0..=self.procs.len() {
            let id = self.next;
            self.next = self.next.wrapping_add(1);
            if let Entry::Vacant(e) = self.procs.entry(id) {
                e.insert(proc);
                return Some(id);
            }
        }
        None
    }

    /// One channel of process `proc` closed; a process left with none goes (unless it is the
    /// spare waiting for its first site).
    fn release(&mut self, proc: u32) {
        let remove = match self.procs.get_mut(&proc) {
            Some(x) => {
                x.channels = x.channels.saturating_sub(1);
                x.channels == 0 && (x.site.is_some() || x.dead)
            }
            None => false,
        };
        if remove {
            self.procs.remove(&proc);
        }
    }
}

/// Which renderer process each renderer channel lives in, by process group (design §13.2,
/// §16.5: one process per site, same-site tabs share it; at the renderer cap sites without
/// cookies share a group), and the tile section of each process. `Browser` attaches
/// channels to it (see `Browser::use_process_tiles`); the process runtime looks up the process
/// of a channel, passes the section to the process it spawns, and keeps a spare. Cloning gives
/// another handle to the same pools.
#[derive(Clone, Default)]
pub struct TilePools(Arc<Mutex<Pools>>);

impl std::fmt::Debug for TilePools {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let p = self.lock();
        f.debug_struct("TilePools")
            .field("processes", &p.procs.len())
            .field("channels", &p.channels.len())
            .finish()
    }
}

impl TilePools {
    /// No processes yet.
    pub fn new() -> TilePools {
        TilePools::default()
    }

    fn lock(&self) -> MutexGuard<'_, Pools> {
        lock(&self.0)
    }

    fn new_proc() -> io::Result<Proc> {
        Ok(Proc {
            site: None,
            pool: Arc::new(TilePool::create()?),
            dead: false,
            channels: 0,
        })
    }

    /// Put channel `renderer` in the process of group `site` (a site, or the group of the site
    /// whose process it shares): the live process of that group, else the spare (which then
    /// belongs to it), else a new one. Returns the channel's memory, whose tiles come from that
    /// process's section.
    pub(crate) fn attach(&self, renderer: RendererId, site: &str) -> io::Result<SharedMemory> {
        let mut guard = self.lock();
        let p = &mut *guard;
        let found = p
            .procs
            .iter()
            .find(|(_, x)| !x.dead && x.site.as_deref() == Some(site))
            .or_else(|| p.procs.iter().find(|(_, x)| !x.dead && x.site.is_none()))
            .map(|(id, _)| *id);
        let id = match found {
            Some(id) => id,
            None => p
                .add(Self::new_proc()?)
                .ok_or_else(|| io::Error::other("too many renderer processes"))?,
        };
        let memory = {
            let Some(proc) = p.procs.get_mut(&id) else {
                return Err(io::Error::other("renderer process vanished"));
            };
            proc.site = Some(site.to_owned());
            proc.channels += 1;
            SharedMemory::with_pool(proc.pool.clone())
        };
        if let Some((old, _)) = p.channels.insert(renderer, (id, memory.clone())) {
            p.release(old);
        }
        Ok(memory)
    }

    /// Channel `renderer` closed. Its tiles go back to the section once the browser drops its
    /// own handle too.
    pub(crate) fn detach(&self, renderer: RendererId) {
        let gone = {
            let mut guard = self.lock();
            let p = &mut *guard;
            let entry = p.channels.remove(&renderer);
            if let Some((proc, _)) = &entry {
                p.release(*proc);
            }
            entry
        };
        drop(gone);
    }

    /// The process channel `renderer` lives in, unless that process died.
    pub fn process_of(&self, renderer: RendererId) -> Option<u32> {
        let p = self.lock();
        let &(id, _) = p.channels.get(&renderer)?;
        p.procs.get(&id).filter(|x| !x.dead).map(|_| id)
    }

    /// The site process `proc` is locked to (`None`: the spare, or no such process).
    pub fn site_of(&self, proc: u32) -> Option<String> {
        self.lock().procs.get(&proc).and_then(|x| x.site.clone())
    }

    /// A handle to the tile section of process `proc`, to pass to it at spawn.
    pub fn section(&self, proc: u32) -> io::Result<resincore_platform::SharedMemory> {
        match self.lock().procs.get(&proc) {
            Some(x) => x.pool.shm.try_clone(),
            None => Err(io::Error::other("no such renderer process")),
        }
    }

    /// The memory of channel `renderer` (large bodies are taken from and put into it).
    pub fn channel_memory(&self, renderer: RendererId) -> Option<SharedMemory> {
        self.lock().channels.get(&renderer).map(|(_, m)| m.clone())
    }

    /// A new spare process (no site yet): the next channel of a site without a process takes
    /// it. Returns its number.
    pub fn add_spare(&self) -> io::Result<u32> {
        let proc = Self::new_proc()?;
        self.lock()
            .add(proc)
            .ok_or_else(|| io::Error::other("too many renderer processes"))
    }

    /// Whether process `proc` is a live spare no site has claimed.
    pub fn is_spare(&self, proc: u32) -> bool {
        self.lock()
            .procs
            .get(&proc)
            .is_some_and(|x| !x.dead && x.site.is_none())
    }

    /// Process `proc` died: no new channel goes to it. It is forgotten once its channels are
    /// detached (at once if it has none).
    pub fn mark_dead(&self, proc: u32) {
        let mut p = self.lock();
        let empty = match p.procs.get_mut(&proc) {
            Some(x) => {
                x.dead = true;
                x.channels == 0
            }
            None => false,
        };
        if empty {
            p.procs.remove(&proc);
        }
    }

    /// Live processes (the spare included).
    pub fn process_count(&self) -> usize {
        self.lock().procs.values().filter(|x| !x.dead).count()
    }

    /// Most renderer processes (design §16.5; `Browser` sets it from its `MemoryPolicy`).
    pub fn process_cap(&self) -> usize {
        self.lock().cap
    }

    /// Change the most renderer processes (at least 1).
    pub fn set_process_cap(&self, cap: usize) {
        self.lock().cap = cap.max(1);
    }

    /// Bytes of tile buffers handed out in every section, counted once (ADR 0012).
    pub fn tile_bytes(&self) -> u64 {
        let slots: usize = self.lock().procs.values().map(|x| x.pool.in_use()).sum();
        (slots as u64).saturating_mul(TILE_BYTES as u64)
    }
}

/// A renderer process's view of its tile section (`--shm=`), shared by its channels.
#[derive(Clone)]
pub struct ChildTiles(Rc<RefCell<(ShmMapping, Vec<u8>)>>, Arc<ScriptWatch>);

impl std::fmt::Debug for ChildTiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ChildTiles")
    }
}

impl ChildTiles {
    /// Wraps the writable mapping of the section; fails if it is shorter than
    /// [`SECTION_BYTES`] or read-only.
    pub fn new(view: ShmMapping) -> io::Result<ChildTiles> {
        if view.len() < SECTION_BYTES || !view.is_writable() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "tile section too small or read-only",
            ));
        }
        Ok(ChildTiles(
            Rc::new(RefCell::new((view, Vec::new()))),
            ScriptWatch::new(),
        ))
    }

    /// The process's busy count and stop flag, shared by its channels.
    pub fn watch(&self) -> Arc<ScriptWatch> {
        self.1.clone()
    }

    fn write(&self, slot: u32, pixels: &[u32]) -> bool {
        let Some(at) = slot_offset(slot) else {
            return false;
        };
        if pixels.len() != TILE_PIXELS {
            return false;
        }
        let Ok(mut guard) = self.0.try_borrow_mut() else {
            return false;
        };
        let (view, bytes) = &mut *guard;
        pixels_to_bytes(pixels, bytes);
        view.write_at(at, bytes.as_slice()).is_ok()
    }
}

/// Start the thread of a renderer process that copies `watch`'s busy count into the control
/// words of its section (`view`, a second writable mapping of it) and the browser's stop
/// request out of them (phase-4 design §10.4). It runs for the life of the process.
pub fn watch_section(mut view: ShmMapping, watch: Arc<ScriptWatch>) -> io::Result<()> {
    if view.len() < SECTION_BYTES || !view.is_writable() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "tile section too small or read-only",
        ));
    }
    std::thread::Builder::new()
        .name("script-watch".into())
        .spawn(move || {
            loop {
                let _ = view.write_at(BUSY_AT, &watch.count().to_le_bytes());
                let mut word = [0; 4];
                if view.read_at(STOP_AT, &mut word).is_ok() && u32::from_le_bytes(word) != 0 {
                    watch.request_stop();
                    let _ = view.write_at(STOP_AT, &0u32.to_le_bytes());
                }
                std::thread::sleep(WATCH_PERIOD);
            }
        })
        .map(|_| ())
}

/// The memory of one channel in a renderer process: tiles in the process's section, large
/// bodies from the browser as blobs that crossed the pipe ([`ChildMemory::add_blob`]), large
/// selections for the browser kept until they are sent ([`ChildMemory::take_outgoing`]).
pub struct ChildMemory {
    tiles: ChildTiles,
    incoming: RefCell<BTreeMap<u32, Vec<u8>>>,
    incoming_bytes: Cell<usize>,
    outgoing: RefCell<BTreeMap<u32, Vec<u8>>>,
    next: Cell<u32>,
}

impl std::fmt::Debug for ChildMemory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChildMemory")
            .field("incoming_bytes", &self.incoming_bytes.get())
            .finish()
    }
}

impl ChildMemory {
    /// A channel drawing into `tiles`.
    pub fn new(tiles: ChildTiles) -> ChildMemory {
        ChildMemory {
            tiles,
            incoming: RefCell::new(BTreeMap::new()),
            incoming_bytes: Cell::new(0),
            outgoing: RefCell::new(BTreeMap::new()),
            next: Cell::new(1),
        }
    }

    /// Keep the bytes the browser's next message names `shm`; `false` (and dropped) past the
    /// limits.
    pub fn add_blob(&self, shm: ShmId, bytes: Vec<u8>) -> bool {
        let Ok(mut map) = self.incoming.try_borrow_mut() else {
            return false;
        };
        let held = self.incoming_bytes.get();
        if map.len() >= MAX_CHILD_BLOBS || held.saturating_add(bytes.len()) > MAX_CHILD_BLOB_BYTES {
            return false;
        }
        let len = bytes.len();
        let freed = map.insert(shm.0, bytes).map_or(0, |old| old.len());
        self.incoming_bytes
            .set(held.saturating_sub(freed).saturating_add(len));
        true
    }

    /// The bytes of outgoing region `shm` (to send ahead of the message naming it).
    pub fn take_outgoing(&self, shm: ShmId) -> Option<Vec<u8>> {
        self.outgoing.try_borrow_mut().ok()?.remove(&shm.0)
    }
}

impl HostMemory for ChildMemory {
    fn write_tile(&self, shm: ShmId, pixels: &[u32]) -> bool {
        self.tiles.write(shm.0, pixels)
    }

    fn take_bytes(&self, shm: ShmId, len: u32) -> Option<Vec<u8>> {
        let mut b = self.incoming.try_borrow_mut().ok()?.remove(&shm.0)?;
        self.incoming_bytes
            .set(self.incoming_bytes.get().saturating_sub(b.len()));
        b.truncate(len as usize);
        Some(b)
    }

    fn put_bytes(&self, bytes: &[u8]) -> Option<ShmId> {
        let mut map = self.outgoing.try_borrow_mut().ok()?;
        if map.len() >= MAX_CHILD_OUTGOING || bytes.len() > MAX_SELECTION {
            return None;
        }
        let id = self.next.get();
        self.next.set(id.wrapping_add(1));
        map.insert(id, bytes.to_vec());
        Some(ShmId(id))
    }

    fn script_watch(&self) -> Option<Arc<ScriptWatch>> {
        Some(self.tiles.watch())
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

    #[test]
    fn channels_share_the_process_of_their_site() {
        let pools = TilePools::new();
        let a1 = pools.attach(RendererId(1), "https://a.test").expect("a1");
        let a2 = pools.attach(RendererId(2), "https://a.test").expect("a2");
        let b = pools.attach(RendererId(3), "https://b.test").expect("b");
        let pa = pools.process_of(RendererId(1)).expect("process");
        assert_eq!(pools.process_of(RendererId(2)), Some(pa));
        assert_ne!(pools.process_of(RendererId(3)), Some(pa));
        assert_eq!(pools.process_count(), 2);
        assert!(a1.in_process_section() && a2.in_process_section() && b.in_process_section());
        // Tiles of one process never share a slot; blob ids stay above the slots.
        let t1 = a1.alloc_tile().expect("tile");
        let t2 = a2.alloc_tile().expect("tile");
        assert_ne!(t1, t2);
        assert!((t1.0 as usize) < POOL_TILES && (t2.0 as usize) < POOL_TILES);
        assert!(a1.put_blob(b"x").expect("blob").0 as usize >= POOL_TILES);
        // What the renderer process writes, the browser reads.
        let section = pools.section(pa).expect("section");
        let child = ChildMemory::new(ChildTiles::new(section.map().expect("map")).expect("tiles"));
        let px: Vec<u32> = (0..TILE_PIXELS as u32).map(|i| i | 0xFF00_0000).collect();
        assert!(child.write_tile(t2, &px));
        assert!(!child.write_tile(ShmId(POOL_TILES as u32), &px));
        assert_eq!(
            a2.with_tile(t2, |p| (p[0], p[60_000])),
            Some((px[0], px[60_000]))
        );
        // A spare is claimed by the next new site, and a dead process takes no channel.
        let spare = pools.add_spare().expect("spare");
        assert!(pools.is_spare(spare));
        pools.attach(RendererId(4), "https://c.test").expect("c");
        assert_eq!(pools.process_of(RendererId(4)), Some(spare));
        assert_eq!(pools.site_of(spare).as_deref(), Some("https://c.test"));
        pools.mark_dead(pa);
        assert_eq!(pools.process_of(RendererId(1)), None);
        pools
            .attach(RendererId(5), "https://a.test")
            .expect("a again");
        assert_ne!(pools.process_of(RendererId(5)), Some(pa));
        // Detaching the last channel of a process forgets it.
        let before = pools.process_count();
        pools.detach(RendererId(3));
        assert_eq!(pools.process_count(), before - 1);
    }

    #[test]
    fn child_blobs_are_one_shot_and_bounded() {
        let pools = TilePools::new();
        let _m = pools
            .attach(RendererId(1), "https://a.test")
            .expect("attach");
        let proc = pools.process_of(RendererId(1)).expect("process");
        let section = pools.section(proc).expect("section");
        let child = ChildMemory::new(ChildTiles::new(section.map().expect("map")).expect("tiles"));
        assert!(child.add_blob(ShmId(9), b"body bytes".to_vec()));
        assert_eq!(child.take_bytes(ShmId(9), 4).as_deref(), Some(&b"body"[..]));
        assert_eq!(child.take_bytes(ShmId(9), 4), None);
        assert!(!child.add_blob(ShmId(1), vec![0; MAX_CHILD_BLOB_BYTES + 1]));
        let out = child.put_bytes(b"selection").expect("outgoing");
        assert_eq!(child.take_outgoing(out).as_deref(), Some(&b"selection"[..]));
        assert_eq!(child.take_outgoing(out), None);
        let small = resincore_platform::SharedMemory::create(4096).expect("shm");
        assert!(ChildTiles::new(small.map().expect("map")).is_err());
    }
}
