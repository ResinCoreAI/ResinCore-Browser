//! `AllocCounter` installed as the global allocator counts a known sequence of allocation,
//! reallocation and deallocation exactly (phase-1 design §14.3 K).
//!
//! This binary holds one test so that no other test allocates concurrently.

use resincore_testutil::alloc::{AllocCounter, Usage};

#[global_allocator]
static ALLOC: AllocCounter = AllocCounter::new();

#[test]
fn counts_alloc_realloc_dealloc() {
    ALLOC.count_only_this_thread(); // the harness allocates on other threads
    // Warm up anything lazy in the harness or std before measuring.
    drop(std::hint::black_box(Vec::<u8>::with_capacity(16)));

    ALLOC.reset();
    let start = ALLOC.snapshot();

    // 1. alloc 1000 bytes.
    let mut v: Vec<u8> = Vec::with_capacity(1000);
    v.resize(1000, 7);
    let s1 = ALLOC.snapshot();
    assert_eq!(s1.allocs - start.allocs, 1);
    assert_eq!(s1.bytes_allocated - start.bytes_allocated, 1000);
    assert_eq!(s1.live_bytes - start.live_bytes, 1000);

    // 2. alloc a second block of 24 bytes (three u64).
    let b: Box<[u64; 3]> = Box::new([1, 2, 3]);
    let s2 = ALLOC.snapshot();
    assert_eq!(s2.allocs - start.allocs, 2);
    assert_eq!(s2.live_bytes - start.live_bytes, 1024);

    // 3. realloc 1000 -> 3000: one more allocation of 3000 bytes; live grows by 2000.
    v.reserve_exact(2000);
    assert_eq!(v.capacity(), 3000);
    let s3 = ALLOC.snapshot();
    assert_eq!(s3.allocs - start.allocs, 3);
    assert_eq!(s3.bytes_allocated - start.bytes_allocated, 4024);
    assert_eq!(s3.live_bytes - start.live_bytes, 3024);
    assert_eq!(s3.peak_live_bytes - start.live_bytes, 3024);

    // 4. realloc 3000 -> 1000 (shrink): counted as an allocation of 1000 bytes.
    v.shrink_to_fit();
    let s4 = ALLOC.snapshot();
    assert_eq!(s4.allocs - start.allocs, 4);
    assert_eq!(s4.bytes_allocated - start.bytes_allocated, 5024);
    assert_eq!(s4.live_bytes - start.live_bytes, 1024);

    // 5. dealloc both blocks: live returns to the start, the peak stays.
    drop(b);
    drop(v);
    let s5 = ALLOC.snapshot();
    assert_eq!(s5.allocs - start.allocs, 4);
    assert_eq!(s5.live_bytes, start.live_bytes);
    assert_eq!(s5.peak_live_bytes - start.live_bytes, 3024);

    // `measure` reports the same through `Usage`.
    let ((), usage) = ALLOC.measure(|| {
        let mut w: Vec<u32> = Vec::with_capacity(10); // 40 bytes
        w.extend(0..10);
        w.reserve_exact(10); // realloc to 80 bytes
        std::hint::black_box(&w);
    });
    assert_eq!(
        usage,
        Usage {
            allocs: 2,
            bytes_allocated: 120,
            peak_live_bytes: 80,
            retained_bytes: 0,
        }
    );
}
