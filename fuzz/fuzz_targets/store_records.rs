//! Fuzz target `store_records` (phase-3 design §18): arbitrary bytes opened as a table file
//! of every `resincore-store` table, and as records after a valid header picked by byte 0.
//!
//! Invariants (checked in `resincore_store::fuzzing::store_records`, which a normal test also
//! runs over a corpus): no panic; records are contiguous, of kind != 0 and at most 1 MiB, and
//! re-encode to the same bytes; live bytes never exceed the valid length; compaction output is
//! exactly the live bytes and replays to the same entries.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    resincore_store::fuzzing::store_records(data);
});
