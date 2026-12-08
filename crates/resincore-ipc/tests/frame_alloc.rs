//! `ipc.frame_alloc` = 0 (design §17): encoding a fixed-size message into a reused frame
//! buffer, parsing the frame and decoding it back allocates nothing.
//!
//! One test in this binary: the counting allocator is global.

use resincore_ipc::fuzzing::FixedSizeSet;
use resincore_testutil::alloc::AllocCounter;

#[global_allocator]
static ALLOC: AllocCounter = AllocCounter::new();

#[test]
fn fixed_size_frames_do_not_allocate() {
    ALLOC.count_only_this_thread(); // the harness allocates on other threads
    let set = FixedSizeSet::new();
    assert!(set.len() >= 25);
    let mut wire = Vec::with_capacity(256);
    // Warm up: the buffer already has room, but run once anyway as a real caller would.
    assert!(set.cycle(&mut wire).is_some());
    let (bytes, usage) = ALLOC.measure(|| {
        let mut total = 0;
        for _ in 0..100 {
            total += set.cycle(&mut wire).unwrap_or(0);
        }
        total
    });
    assert!(bytes > 0, "every message survived the cycle");
    assert_eq!(usage.allocs, 0, "{usage:?}");

    // The counter does see allocations: a message with a string allocates on decode.
    let text = resincore_ipc::ToRenderer::ImeCommit(resincore_ipc::BoundedString::truncated("ก"));
    let (back, usage) = ALLOC.measure(|| {
        resincore_ipc::encode_frame(&text, &mut wire).ok()?;
        resincore_ipc::decode_frame::<resincore_ipc::ToRenderer>(&wire).ok()
    });
    assert_eq!(back, Some(text));
    assert!(usage.allocs >= 1, "{usage:?}");
}
