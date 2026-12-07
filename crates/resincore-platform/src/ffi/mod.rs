//! Every call into the operating system (ADR 0011 C.3: `unsafe` lives only here and in `shm`).
//!
//! The submodule for the target OS is re-exported flat; callers outside `ffi` see only safe
//! functions over `OwnedHandle`/`OwnedFd`, slices and `io::Result`.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::*;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::*;

#[cfg(not(any(windows, unix)))]
compile_error!("resincore-platform supports Windows, Linux and macOS only");
