//! Counting global allocator (phase-1 design §12.1).
//!
//! Install in a test binary or in `resincore-bench`:
//!
//! ```ignore
//! #[global_allocator]
//! static ALLOC: resincore_testutil::alloc::AllocCounter = resincore_testutil::alloc::AllocCounter::new();
//! ```
//!
//! This is the only `unsafe` code in phase 1 (ADR 0011 C.2 exception): `GlobalAlloc` is an
//! unsafe trait. Every method forwards to [`System`] unchanged and only updates atomic counters.
//! It never reaches the shipped `resincore` binary.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

thread_local! {
    /// Whether this thread's heap activity is counted while a counter is in
    /// [`AllocCounter::count_only_this_thread`] mode. A `const` initialiser with no destructor:
    /// reading it never allocates, so the allocator may use it.
    static TRACKED: Cell<bool> = const { Cell::new(false) };
}

/// Allocator wrapper that counts allocations and tracks live/peak heap bytes.
pub struct AllocCounter {
    allocs: AtomicU64,
    bytes_allocated: AtomicU64,
    live_bytes: AtomicU64,
    peak_live_bytes: AtomicU64,
    /// Count only threads marked by [`AllocCounter::count_only_this_thread`].
    only_tracked: AtomicBool,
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
            only_tracked: AtomicBool::new(false),
        }
    }

    /// From now on count only the calling thread (and other threads that call this too).
    ///
    /// The test harness runs each test on its own thread while the main thread and the
    /// output capture may allocate at any moment; a test that asserts exact allocation
    /// counts calls this first so those allocations do not leak into its numbers.
    /// Call [`AllocCounter::reset`] afterwards: live bytes counted before the switch include
    /// other threads.
    pub fn count_only_this_thread(&self) {
        TRACKED.with(|t| t.set(true));
        self.only_tracked.store(true, Relaxed);
    }

    /// Whether the calling thread's activity is counted.
    fn counts(&self) -> bool {
        !self.only_tracked.load(Relaxed) || TRACKED.try_with(Cell::get).unwrap_or(false)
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
        // Saturating: in thread-only mode a counted thread may free a block another thread
        // allocated (uncounted), which must not wrap the live size below zero.
        let mut cur = self.live_bytes.load(Relaxed);
        while let Err(seen) =
            self.live_bytes
                .compare_exchange_weak(cur, cur.saturating_sub(size), Relaxed, Relaxed)
        {
            cur = seen;
        }
    }

    /// Bookkeeping of a successful `realloc` from `old` to `new` bytes: counted as one
    /// allocation of `new` bytes, and the block's old size stops being live. The peak sees
    /// `live - old + new` (the allocator may briefly hold both blocks; that is not counted).
    fn moved(&self, old: u64, new: u64) {
        self.shrank(old);
        self.grew(new);
    }

    /// Run `f` and return its result with the counter changes it caused.
    ///
    /// Only meaningful when this counter is the `#[global_allocator]` and no other thread
    /// allocates meanwhile (benchmarks run scenarios on one thread). Resets the counters.
    pub fn measure<R>(&self, f: impl FnOnce() -> R) -> (R, Usage) {
        self.reset();
        let before = self.snapshot();
        let result = f();
        let after = self.snapshot();
        (result, after.since(&before))
    }
}

impl Snapshot {
    /// What happened between `earlier` (taken right after a [`AllocCounter::reset`]) and
    /// `self`.
    pub fn since(&self, earlier: &Snapshot) -> Usage {
        Usage {
            allocs: self.allocs.saturating_sub(earlier.allocs),
            bytes_allocated: self.bytes_allocated.saturating_sub(earlier.bytes_allocated),
            peak_live_bytes: self.peak_live_bytes.saturating_sub(earlier.live_bytes),
            retained_bytes: self.live_bytes as i64 - earlier.live_bytes as i64,
        }
    }
}

/// Heap activity of one measured region (see [`AllocCounter::measure`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// Allocations (`alloc`, `alloc_zeroed` and `realloc` calls).
    pub allocs: u64,
    /// Bytes requested by those allocations.
    pub bytes_allocated: u64,
    /// Highest live heap above the live size at the start of the region.
    pub peak_live_bytes: u64,
    /// Live bytes at the end minus live bytes at the start (negative if the region freed
    /// memory that existed before it).
    pub retained_bytes: i64,
}

impl Default for AllocCounter {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(unsafe_code)]
// SAFETY: every method forwards to `System` with the caller's arguments unchanged, so all
// `GlobalAlloc` contracts are upheld by `System`. Counters are atomics and never allocate;
// the thread filter reads a `const` thread-local `Cell` (no lazy init, no allocation).
unsafe impl GlobalAlloc for AllocCounter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded contract (see impl comment).
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() && self.counts() {
            self.grew(layout.size() as u64);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded contract.
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() && self.counts() {
            self.grew(layout.size() as u64);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded contract.
        unsafe { System.dealloc(ptr, layout) };
        if self.counts() {
            self.shrank(layout.size() as u64);
        }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: forwarded contract.
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null() && self.counts() {
            self.moved(layout.size() as u64, new_size as u64);
        }
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bookkeeping that the `GlobalAlloc` methods call, driven with a known sequence on a
    /// private counter (no allocator installed, so the test harness cannot interfere).
    /// `tests/alloc_counter.rs` checks the same through a real `#[global_allocator]`.
    #[test]
    fn known_sequence() {
        let c = AllocCounter::new();
        let snap = |allocs, bytes_allocated, live_bytes, peak_live_bytes| Snapshot {
            allocs,
            bytes_allocated,
            live_bytes,
            peak_live_bytes,
        };
        c.grew(100); // alloc 100
        assert_eq!(c.snapshot(), snap(1, 100, 100, 100));
        c.grew(50); // alloc 50
        assert_eq!(c.snapshot(), snap(2, 150, 150, 150));
        c.moved(100, 300); // realloc 100 -> 300
        assert_eq!(c.snapshot(), snap(3, 450, 350, 350));
        c.shrank(50); // dealloc 50
        assert_eq!(c.snapshot(), snap(3, 450, 300, 350));
        c.moved(300, 10); // realloc 300 -> 10 (shrink)
        assert_eq!(c.snapshot(), snap(4, 460, 10, 350));
        c.reset(); // counts restart, peak restarts from live
        assert_eq!(c.snapshot(), snap(0, 0, 10, 10));
        c.grew(5);
        c.shrank(10); // dealloc the realloc'd block
        assert_eq!(c.snapshot(), snap(1, 5, 5, 15));
        c.shrank(5);
        assert_eq!(c.snapshot().live_bytes, 0);
    }

    #[test]
    fn usage_since() {
        let before = Snapshot {
            allocs: 0,
            bytes_allocated: 0,
            live_bytes: 1000,
            peak_live_bytes: 1000,
        };
        let after = Snapshot {
            allocs: 3,
            bytes_allocated: 700,
            live_bytes: 900,
            peak_live_bytes: 1500,
        };
        assert_eq!(
            after.since(&before),
            Usage {
                allocs: 3,
                bytes_allocated: 700,
                peak_live_bytes: 500,
                retained_bytes: -100,
            }
        );
    }
}
