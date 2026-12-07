//! Fuzz target `ipc_net` (phase-3 design §18): browser ↔ network frames and payloads through
//! the decoders and `NetChannelState::accept`/`note_sent` in every order. The body lives in
//! `resincore_ipc::fuzzing::fuzz_net` (input format and invariants documented there), so the
//! crate's tests run the same code over a corpus.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    resincore_ipc::fuzzing::fuzz_net(data);
});
