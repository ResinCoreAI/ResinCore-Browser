//! Counting global allocator (phase-1 design §12.1).
//!
//! Install in a test binary or in `patina-bench`:
//!
//! ```ignore
//! #[global_allocator]
//! static ALLOC: patina_testutil::alloc::AllocCounter = patina_testutil::alloc::AllocCounter::new();
//! ```
//!
//! This is the only `unsafe` code in phase 1 (ADR 0011 C.2 exception): `GlobalAlloc` is an
//! unsafe trait. Every method forwards to [`System`] unchanged and only updates atomic counters.
//! It never reaches the shipped `patina` binary.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Allocator wrapper that counts allocations and tracks live/peak heap bytes.
pub struct AllocCounter {
    allocs: AtomicU64,
    bytes_allocated: AtomicU64,
    live_bytes: AtomicU64,
    peak_live_bytes: AtomicU64,
}

/// A point-in-time copy of the counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// Number of `alloc`/`alloc_zeroed`/`realloc` calls.
    pub allocs: u64,
    /// Total bytes requested by those calls.
    pub bytes_allocated: u64,
    /// Bytes currently live.
    pub live_bytes: u64,
    /// Highest `live_bytes` since the last reset.
    pub peak_live_bytes: u64,
}

impl AllocCounter {
    /// A counter with all values zero.
    pub const fn new() -> Self {
        Self {
            allocs: AtomicU64::new(0),
            bytes_allocated: AtomicU64::new(0),
            live_bytes: AtomicU64::new(0),
            peak_live_bytes: AtomicU64::new(0),
        }
    }

    /// Reset counts; the peak restarts from the current live size.
    pub fn reset(&self) {
        self.allocs.store(0, Relaxed);
        self.bytes_allocated.store(0, Relaxed);
        self.peak_live_bytes
            .store(self.live_bytes.load(Relaxed), Relaxed);
    }

    /// Read the counters.
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            allocs: self.allocs.load(Relaxed),
            bytes_allocated: self.bytes_allocated.load(Relaxed),
            live_bytes: self.live_bytes.load(Relaxed),
            peak_live_bytes: self.peak_live_bytes.load(Relaxed),
        }
    }

    fn grew(&self, size: u64) {
        self.allocs.fetch_add(1, Relaxed);
        self.bytes_allocated.fetch_add(size, Relaxed);
        let live = self.live_bytes.fetch_add(size, Relaxed) + size;
        self.peak_live_bytes.fetch_max(live, Relaxed);
    }

    fn shrank(&self, size: u64) {
        self.live_bytes.fetch_sub(size, Relaxed);
    }
}

impl Default for AllocCounter {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(unsafe_code)]
// SAFETY: every method forwards to `System` with the caller's arguments unchanged, so all
// `GlobalAlloc` contracts are upheld by `System`. Counters are atomics and never allocate.
unsafe impl GlobalAlloc for AllocCounter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded contract (see impl comment).
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            self.grew(layout.size() as u64);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded contract.
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            self.grew(layout.size() as u64);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded contract.
        unsafe { System.dealloc(ptr, layout) };
        self.shrank(layout.size() as u64);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: forwarded contract.
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            self.shrank(layout.size() as u64);
            self.grew(new_size as u64);
        }
        p
    }
}
