//! Fuzz target `js_eval` (phase-4 design §15): run hostile scripts under tight limits with the
//! collector in stress mode. Never panics, never overflows the stack, always ends (step and heap
//! limits), and the runtime stays usable after any outcome.
#![no_main]

use libfuzzer_sys::fuzz_target;
use resincore_script::vm::{Runtime, RuntimeLimits};

fuzz_target!(|data: &[u8]| {
    let Ok(src) = std::str::from_utf8(data) else {
        return;
    };
    let mut rt = Runtime::new(RuntimeLimits {
        max_steps: Some(200_000),
        max_heap_bytes: 16 * 1024 * 1024,
        max_frames: 500,
        gc_stress: data.first().is_some_and(|b| b & 1 == 1),
        ..RuntimeLimits::default()
    });
    rt.set_random_seed(1);
    rt.install_test262_host();
    let _ = rt.eval_script(src);
    rt.collect_garbage();
    let v = rt
        .eval_script("[1, 2, 3].map(x => x * 2).join()")
        .expect("runtime still usable");
    assert_eq!(rt.display(v), "2,4,6");
});
