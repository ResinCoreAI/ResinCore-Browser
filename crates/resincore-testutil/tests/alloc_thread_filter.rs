//! `AllocCounter::count_only_this_thread`: another thread's heap activity is not counted.
//!
//! This file installs the counter as the global allocator, so it holds only this test.

use resincore_testutil::alloc::AllocCounter;
use std::hint::black_box;

#[global_allocator]
static ALLOC: AllocCounter = AllocCounter::new();

#[test]
fn other_threads_are_not_counted() {
    ALLOC.count_only_this_thread();
    ALLOC.reset();
    let before = ALLOC.snapshot();

    // Another thread allocates and frees a lot; none of it may show up.
    std::thread::spawn(|| {
        for i in 0..100 {
            black_box(vec![0u8; 1024 + i]);
        }
    })
    .join()
    .expect("join");
    let after_other = ALLOC.snapshot();
    // `spawn`/`join` themselves allocate on this thread (thread handle, closure box), so
    // compare against what this thread did, not zero: the other thread's 100 vectors of
    // ~100 KiB in total must not be among it.
    assert!(
        after_other.bytes_allocated - before.bytes_allocated < 16 * 1024,
        "other thread counted: {} bytes",
        after_other.bytes_allocated - before.bytes_allocated
    );

    // This thread still counts.
    let v = black_box(vec![0u8; 4096]);
    let after_own = ALLOC.snapshot();
    assert_eq!(after_own.allocs, after_other.allocs + 1);
    assert_eq!(
        after_own.bytes_allocated,
        after_other.bytes_allocated + 4096
    );
    drop(v);
    // Freeing never wraps the live size, even when other threads' blocks were uncounted.
    assert!(ALLOC.snapshot().live_bytes < u64::MAX / 2);
}
