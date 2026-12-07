//! An owned OS handle (Windows `HANDLE`, Unix file descriptor).

use std::io;
use std::sync::Mutex;

use crate::ffi;
use crate::token::{invalid, parse_u64};

#[cfg(windows)]
pub(crate) type Owned = std::os::windows::io::OwnedHandle;
#[cfg(unix)]
pub(crate) type Owned = std::os::fd::OwnedFd;

/// An owned OS handle, closed on drop.
///
/// Handles this crate creates are never inheritable: a child only receives the handles given
/// to [`Command`](crate::Command), which hands it a token to turn back into a handle with
/// [`OsHandle::from_arg`].
#[derive(Debug)]
pub struct OsHandle(pub(crate) Owned);

impl OsHandle {
    /// A second handle to the same object (non-inheritable).
    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self(self.0.try_clone()?))
    }

    /// Takes ownership of a handle the parent passed with
    /// [`Command::pass_handle`](crate::Command::pass_handle); `token` is the string that call
    /// returned.
    ///
    /// Each token can be adopted once per process: a second call with the same value fails, so
    /// two owners never close the same handle. The value is checked to name an open handle.
    pub fn from_arg(token: &str) -> io::Result<Self> {
        Self::adopt(parse_u64(token)?)
    }

    pub(crate) fn adopt(value: u64) -> io::Result<Self> {
        claim(value)?;
        ffi::adopt_inherited(value).map(Self)
    }

    /// The integer value of the handle in this process (for tokens; on Unix the child sees
    /// renumbered descriptors instead).
    #[cfg(windows)]
    pub(crate) fn raw_value(&self) -> u64 {
        ffi::raw_value(&self.0)
    }
}

/// Most handles a process adopts from its parent over its lifetime.
const MAX_ADOPTED: usize = 64;

/// Values already adopted in this process.
static ADOPTED: Mutex<Vec<u64>> = Mutex::new(Vec::new());

fn claim(value: u64) -> io::Result<()> {
    let mut adopted = ADOPTED.lock().unwrap_or_else(|e| e.into_inner());
    if adopted.contains(&value) {
        return Err(invalid("handle token already adopted"));
    }
    if adopted.len() >= MAX_ADOPTED {
        return Err(invalid("too many adopted handles"));
    }
    adopted.push(value);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_arg_rejects_garbage_and_non_handles() {
        for bad in ["", "x", "-4", "4 ", "99999999999999999999999"] {
            assert!(OsHandle::from_arg(bad).is_err(), "{bad:?}");
        }
        // A value that parses but names no open handle (high, multiple of 4).
        assert!(OsHandle::from_arg("4000000000").is_err());
    }

    #[test]
    fn a_value_is_adopted_at_most_once() {
        // The registry refuses a repeat before asking the OS; the value need not be valid.
        let v = 4_000_000_004;
        let _ = OsHandle::adopt(v);
        assert!(OsHandle::adopt(v).is_err());
    }
}
