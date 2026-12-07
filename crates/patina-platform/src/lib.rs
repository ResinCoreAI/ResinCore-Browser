//! OS services the engine needs (phase-3 design §12.5): shared memory, pipes and socket
//! pairs, spawning a child with handles, profile and cache directories, the clipboard and the
//! single-instance lock.
//!
//! `unsafe` is allowed only in modules named `ffi` or `shm` (ADR 0011 C.3); each exposes a
//! safe wrapper that is the only way other crates use it. Windows is implemented and tested in
//! wave A; Linux and macOS must pass `cargo check --target` until CI runs them.
//!
//! P0 status: empty; WP-PL fills it in.
