//! OS services the engine needs (phase-3 design §12.5): shared memory, a duplex byte pipe,
//! spawning a child that inherits only the handles it is given, the clipboard, and the memory
//! of processes and of the machine ([`memory`]).
//!
//! `unsafe` is allowed only in the modules named `ffi` and `shm` (ADR 0011 C.3); each exposes a
//! safe wrapper that is the only way other crates use it. `UNSAFE.md` next to `Cargo.toml` lists
//! every `unsafe` block and the invariant it relies on. Windows is implemented and tested in
//! wave A; the Linux and macOS code is compiled and linted for those targets but has not run on
//! them yet (phase-3 design §3 rule 2).
//!
//! The crate knows nothing about IPC messages: `resincore-ipc` builds its OS transport on
//! [`OsPipe`] and [`SharedMemory`] in wave B, never the other way round (design §2).
//!
//! Not here yet (design §12.5): `SingleInstance` (needs the "open URL" endpoint of wave B) and
//! clipboard on Linux/macOS (design §23 item 11; [`SystemClipboard`] returns
//! [`std::io::ErrorKind::Unsupported`] there).
#![warn(clippy::undocumented_unsafe_blocks)]

#[allow(unsafe_code)]
mod ffi;
#[allow(unsafe_code)]
mod shm;

pub mod appearance;
pub mod caption;
pub mod clipboard;
pub mod dirs;
mod handle;
pub mod memory;
pub mod pipe;
pub mod process;
pub mod timezone;
mod token;

pub use caption::{CaptionHook, CaptionMap, CaptionNotice, CaptionRect};
pub use clipboard::{Clipboard, MemoryClipboard, SystemClipboard};
pub use handle::OsHandle;
pub use pipe::{ChannelPair, OsPipe};
pub use process::{ChildProcess, Command, ExitStatus, MAX_PASSED_HANDLES, Stdio};
pub use shm::{MAX_SHM_LEN, SharedMemory, ShmMapping};
