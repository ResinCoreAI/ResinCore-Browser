//! Decompression bomb: ~10 KiB of gzip that expands to 10 MiB of zero bytes, decoded through
//! a small caller buffer. The decoder must not allocate beyond its own window and tables
//! (design §10.1, §12.2 `inflate.bomb_peak_live_bytes` ≤ 2 MiB).
//!
//! This file installs a counting global allocator, so it holds only this test.

use resincore_inflate::{Format, Inflater, Status};
use resincore_testutil::alloc::AllocCounter;

#[global_allocator]
static ALLOC: AllocCounter = AllocCounter::new();

/// 10 MiB of zeros, gzip level 9 (see `tests/data/README.md`). Static data: no heap use.
static BOMB: &[u8] = include_bytes!("data/bomb.gz");

const PLAIN_LEN: u64 = 10 * 1024 * 1024;

#[test]
fn bomb_peak_heap_is_bounded() {
    assert!(BOMB.len() < 12 * 1024, "bomb is {} bytes", BOMB.len());
    let mut out = [0u8; 4096]; // caller buffer on the stack

    // The harness's main thread and output capture allocate on their own schedule; count
    // only this test's thread so the exact allocation counts below are stable.
    ALLOC.count_only_this_thread();
    ALLOC.reset();
    let before = ALLOC.snapshot();
    let mut inf = Inflater::new(Format::Gzip);
    let after_new = ALLOC.snapshot();

    let mut off = 0;
    let mut produced = 0u64;
    let mut nonzero = false;
    loop {
        let p = inf.inflate(&BOMB[off..], &mut out, true).expect("inflate");
        off += p.consumed;
        produced += p.produced as u64;
        nonzero |= out[..p.produced].iter().any(|&b| b != 0);
        if p.status == Status::Done {
            break;
        }
    }
    let end = ALLOC.snapshot();
    drop(inf);

    assert_eq!(produced, PLAIN_LEN);
    assert!(!nonzero, "bomb output must be all zero bytes");
    assert_eq!(off, BOMB.len());

    let peak = end.peak_live_bytes - before.live_bytes;
    println!(
        "inflate.bomb_peak_live_bytes = {peak} ({} -> {produced} bytes, {} allocations)",
        BOMB.len(),
        end.allocs
    );
    // Everything is allocated in `new`; decoding allocates nothing.
    assert_eq!(end.allocs, after_new.allocs, "inflate() allocated");
    assert!(
        after_new.allocs <= 2,
        "new() made {} allocations",
        after_new.allocs
    );
    // Window (32 KiB) + Huffman tables: about 40 KiB, far below the 2 MiB gate.
    assert!(peak <= 48 * 1024, "peak live heap {peak} bytes");
    assert!(peak <= 2 * 1024 * 1024);
}
