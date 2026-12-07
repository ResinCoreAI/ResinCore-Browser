//! Every call into the operating system (ADR 0011 C.3: `unsafe` lives only here).
//!
//! The submodule for the target OS is re-exported flat; callers outside `ffi` see only safe
//! functions over slices, paths and `io::Result`. `UNSAFE.md` next to `Cargo.toml` lists every
//! `unsafe` block and the invariant it relies on.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::*;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::*;
