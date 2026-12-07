//! Shared-memory regions (phase-3 design §12.5).
//!
//! A [`SharedMemory`] owns the OS handle of a region; [`ShmMapping`] is a view of it in this
//! process. The other process may be hostile and may write the region at any moment, so a
//! mapping never hands out `&[u8]`/`&mut [u8]` into shared memory: data is copied in and out
//! with [`ShmMapping::read_at`] / [`ShmMapping::write_at`], and the caller validates the copy
//! (copy, then validate, so a peer cannot change bytes between the check and the use).
//!
//! The size of a region cannot change after creation (Windows sections are fixed; Linux memfds
//! are sealed against shrink and grow; macOS shm objects accept a single `ftruncate`), so a
//! peer cannot make a mapping fault by truncating it. Regions received from a peer are checked
//! for this before they are mapped.

use std::io;
use std::ptr;

use crate::ffi;
use crate::handle::OsHandle;
use crate::token::{invalid, parse_u64};

/// Largest region [`SharedMemory::create`] makes or a token may name: 256 MiB, the per-image
/// decode limit of design §7.
pub const MAX_SHM_LEN: usize = 256 << 20;

fn check_len(len: usize) -> io::Result<()> {
    if len == 0 || len > MAX_SHM_LEN {
        return Err(invalid("shared memory length out of range"));
    }
    Ok(())
}

/// A shared-memory region: the OS handle, its length and whether this handle may write.
#[derive(Debug)]
pub struct SharedMemory {
    handle: OsHandle,
    /// macOS: a read-only descriptor opened before the object's name was unlinked (the only
    /// way to get one later). `None` elsewhere.
    ro_twin: Option<OsHandle>,
    len: usize,
    writable: bool,
}

impl SharedMemory {
    /// A new zero-filled region of `len` bytes (1..=[`MAX_SHM_LEN`]), writable.
    pub fn create(len: usize) -> io::Result<Self> {
        check_len(len)?;
        #[cfg(windows)]
        let (handle, ro_twin) = (ffi::shm_create(len)?, None);
        #[cfg(unix)]
        let (handle, ro_twin) = {
            let c = ffi::shm_create(len)?;
            (c.rw, c.ro.map(OsHandle))
        };
        Ok(Self {
            handle: OsHandle(handle),
            ro_twin,
            len,
            writable: true,
        })
    }

    /// Length in bytes.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Always `false`: regions are at least one byte.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Whether [`map`](Self::map) gives a writable view.
    pub fn is_writable(&self) -> bool {
        self.writable
    }

    /// Maps the region: writable if this handle may write, read-only otherwise.
    pub fn map(&self) -> io::Result<ShmMapping> {
        self.map_with(self.writable)
    }

    /// Maps the region read-only.
    pub fn map_read_only(&self) -> io::Result<ShmMapping> {
        self.map_with(false)
    }

    fn map_with(&self, writable: bool) -> io::Result<ShmMapping> {
        let raw = ffi::shm_map(&self.handle.0, self.len, writable)?;
        Ok(ShmMapping { raw, writable })
    }

    /// Returns a handle for the peer that can only map the region read-only, and stops this
    /// handle from making new writable mappings. Mappings that already exist stay writable, so
    /// the usual order is: `create`, `map`, write, `seal_read_only`, pass the result.
    ///
    /// - Windows: a duplicate with only `FILE_MAP_READ` access. Sections are created with a
    ///   DACL that grants nothing beyond read (`D:P(A;;GR;;;OW)`), so the peer cannot
    ///   re-duplicate the handle with write access or rewrite the DACL, even as the same user.
    /// - Linux: `F_SEAL_FUTURE_WRITE` on the memfd (no new writable mapping or `write` through
    ///   any descriptor, even one the peer reopens through `/proc`) plus a descriptor reopened
    ///   `O_RDONLY`. Needs Linux 5.1 or later; older kernels make this call fail.
    /// - macOS: the read-only descriptor opened at creation.
    pub fn seal_read_only(&mut self) -> io::Result<SharedMemory> {
        let handle = self.read_only_handle()?;
        self.writable = false;
        Ok(SharedMemory {
            handle,
            ro_twin: None,
            len: self.len,
            writable: false,
        })
    }

    #[cfg(windows)]
    fn read_only_handle(&self) -> io::Result<OsHandle> {
        ffi::duplicate(&self.handle.0, Some(ffi::SECTION_READ_ONLY)).map(OsHandle)
    }

    #[cfg(target_os = "linux")]
    fn read_only_handle(&self) -> io::Result<OsHandle> {
        if !self.writable {
            return self.handle.try_clone();
        }
        ffi::shm_seal_read_only(&self.handle.0).map(OsHandle)
    }

    #[cfg(target_os = "macos")]
    fn read_only_handle(&self) -> io::Result<OsHandle> {
        match (&self.ro_twin, self.writable) {
            (Some(twin), _) => twin.try_clone(),
            (None, false) => self.handle.try_clone(),
            (None, true) => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "region has no read-only descriptor",
            )),
        }
    }

    /// A second handle to the same region with the same rights.
    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            handle: self.handle.try_clone()?,
            ro_twin: self.ro_twin.as_ref().map(OsHandle::try_clone).transpose()?,
            len: self.len,
            writable: self.writable,
        })
    }

    /// Takes ownership of a region the parent passed with
    /// [`Command::pass_shm`](crate::Command::pass_shm); `token` is the string that call
    /// returned. The region is checked to be at least as long as the token says, fixed in size,
    /// and mappable with the rights the token names.
    pub fn from_arg(token: &str) -> io::Result<Self> {
        let mut parts = token.split(':');
        let (Some(h), Some(len), Some(mode), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(invalid("malformed shared memory token"));
        };
        let writable = match mode {
            "rw" => true,
            "ro" => false,
            _ => return Err(invalid("malformed shared memory token")),
        };
        let len = usize::try_from(parse_u64(len)?).map_err(|_| invalid("length out of range"))?;
        check_len(len)?;
        let handle = OsHandle::adopt(parse_u64(h)?)?;
        Self::from_handle(handle, len, writable)
    }

    /// Wraps a handle received from elsewhere after checking it (see [`from_arg`](Self::from_arg)).
    pub(crate) fn from_handle(handle: OsHandle, len: usize, writable: bool) -> io::Result<Self> {
        check_len(len)?;
        #[cfg(unix)]
        {
            if ffi::shm_size(&handle.0)? < len as u64 {
                return Err(invalid("shared memory region shorter than its token says"));
            }
            if !ffi::shm_size_is_fixed(&handle.0)? {
                return Err(invalid(
                    "shared memory region is not sealed against shrinking",
                ));
            }
        }
        // A trial mapping checks the rights (and on Windows the section size).
        drop(ffi::shm_map(&handle.0, len, writable)?);
        Ok(Self {
            handle,
            ro_twin: None,
            len,
            writable,
        })
    }

    pub(crate) fn handle(&self) -> &OsHandle {
        &self.handle
    }

    /// The `:len:mode` part of this region's token.
    pub(crate) fn token_suffix(&self) -> String {
        format!(":{}:{}", self.len, if self.writable { "rw" } else { "ro" })
    }
}

/// A view of a [`SharedMemory`] region in this process; unmapped on drop. It stays valid after
/// the `SharedMemory` it came from is dropped.
///
/// Access is by copy only (see the module docs). `Send` but not `Sync`: writes need `&mut`.
#[derive(Debug)]
pub struct ShmMapping {
    raw: ffi::RawMapping,
    writable: bool,
}

// SAFETY: the mapping is process-wide memory, not tied to the creating thread; the raw pointer
// is only dereferenced inside `read_at`/`write_at`, and writes need `&mut self`, so moving the
// owner to another thread cannot create unsynchronized access from this process.
unsafe impl Send for ShmMapping {}

impl ShmMapping {
    /// Length in bytes.
    pub fn len(&self) -> usize {
        self.raw.len()
    }

    /// Always `false`: regions are at least one byte.
    pub fn is_empty(&self) -> bool {
        self.raw.len() == 0
    }

    /// Whether [`write_at`](Self::write_at) is allowed.
    pub fn is_writable(&self) -> bool {
        self.writable
    }

    fn range_end(&self, offset: usize, count: usize) -> io::Result<usize> {
        offset
            .checked_add(count)
            .filter(|&end| end <= self.raw.len())
            .ok_or_else(|| invalid("range outside the shared memory region"))
    }

    /// Copies `dst.len()` bytes starting at `offset` out of the region.
    pub fn read_at(&self, offset: usize, dst: &mut [u8]) -> io::Result<()> {
        self.range_end(offset, dst.len())?;
        if dst.is_empty() {
            return Ok(());
        }
        // SAFETY: `offset + dst.len() <= len` (checked above) and the view is mapped readable
        // for `len` bytes until `self.raw` drops, so the source range is valid. `dst` is a Rust
        // slice and no Rust reference into mapped memory is ever created, so the ranges cannot
        // overlap. The peer may write concurrently; the copy then yields some mix of old and new
        // bytes, which callers treat as untrusted data.
        unsafe {
            ptr::copy_nonoverlapping(self.raw.as_ptr().add(offset), dst.as_mut_ptr(), dst.len());
        }
        Ok(())
    }

    /// Copies `src` into the region starting at `offset`. Fails on a read-only mapping.
    pub fn write_at(&mut self, offset: usize, src: &[u8]) -> io::Result<()> {
        if !self.writable {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "read-only shared memory mapping",
            ));
        }
        self.range_end(offset, src.len())?;
        if src.is_empty() {
            return Ok(());
        }
        // SAFETY: the range is inside the view (checked above), the view is mapped writable
        // (`writable` is set only for views mapped with write access), and `src` cannot overlap
        // mapped memory (no Rust reference into it exists). `&mut self` excludes concurrent
        // access from this process.
        unsafe {
            ptr::copy_nonoverlapping(src.as_ptr(), self.raw.as_ptr().add(offset), src.len());
        }
        Ok(())
    }

    /// A copy of the whole region.
    pub fn to_vec(&self) -> Vec<u8> {
        let mut v = vec![0u8; self.raw.len()];
        // Cannot fail: the range is exactly the view.
        let _ = self.read_at(0, &mut v);
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_rejects_bad_lengths() {
        assert!(SharedMemory::create(0).is_err());
        assert!(SharedMemory::create(MAX_SHM_LEN + 1).is_err());
    }

    #[test]
    fn two_handles_in_one_process_see_the_same_bytes() {
        let a = SharedMemory::create(10_000).unwrap();
        let b = a.try_clone().unwrap();
        let mut ma = a.map().unwrap();
        let mb = b.map().unwrap();
        ma.write_at(9_990, b"0123456789").unwrap();
        let mut got = [0u8; 10];
        mb.read_at(9_990, &mut got).unwrap();
        assert_eq!(&got, b"0123456789");
        // Fresh regions are zero-filled.
        let mut head = [1u8; 16];
        mb.read_at(0, &mut head).unwrap();
        assert_eq!(head, [0u8; 16]);
    }

    #[test]
    fn mapping_bounds_are_checked() {
        let shm = SharedMemory::create(100).unwrap();
        let mut m = shm.map().unwrap();
        let mut buf = [0u8; 8];
        assert!(m.read_at(93, &mut buf).is_err());
        assert!(m.read_at(usize::MAX, &mut buf).is_err());
        assert!(m.write_at(usize::MAX - 2, &buf).is_err());
        assert!(m.read_at(92, &mut buf).is_ok());
        assert!(m.read_at(100, &mut []).is_ok());
        assert!(m.read_at(101, &mut []).is_err());
        assert_eq!(m.to_vec().len(), 100);
    }

    #[test]
    fn sealed_region_gives_a_read_only_peer_handle() {
        let mut shm = SharedMemory::create(4096).unwrap();
        let mut writer = shm.map().unwrap();
        writer.write_at(0, b"before seal").unwrap();
        let ro = shm.seal_read_only().unwrap();
        assert!(!ro.is_writable());
        assert!(!shm.is_writable());
        // The existing writable mapping keeps working and the peer sees its writes.
        writer.write_at(0, b"after  seal").unwrap();
        let mut view = ro.map().unwrap();
        assert!(!view.is_writable());
        assert!(view.write_at(0, b"x").is_err());
        let mut got = [0u8; 11];
        view.read_at(0, &mut got).unwrap();
        assert_eq!(&got, b"after  seal");
        // The read-only handle cannot be talked into a writable view.
        assert!(ro.map_with(true).is_err());
        // Neither can the sealed original.
        assert!(shm.map().is_ok_and(|m| !m.is_writable()));
    }

    #[test]
    fn from_handle_checks_the_claimed_length() {
        let shm = SharedMemory::create(4096).unwrap();
        let h = shm.handle().try_clone().unwrap();
        // Claiming more than the section holds must fail before any byte is touched.
        assert!(SharedMemory::from_handle(h, 3 * 65_536, true).is_err());
        let h = shm.handle().try_clone().unwrap();
        let ok = SharedMemory::from_handle(h, 4096, true).unwrap();
        assert_eq!(ok.len(), 4096);
    }

    #[test]
    fn from_arg_rejects_malformed_tokens() {
        for bad in [
            "",
            "4",
            "4:10",
            "4:10:rx",
            "4:10:rw:extra",
            "4:0:rw",
            "4:268435457:rw",
            "x:10:rw",
            "4:-1:ro",
        ] {
            assert!(SharedMemory::from_arg(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn token_suffix_names_length_and_mode() {
        let mut shm = SharedMemory::create(64).unwrap();
        assert_eq!(shm.token_suffix(), ":64:rw");
        let ro = shm.seal_read_only().unwrap();
        assert_eq!(ro.token_suffix(), ":64:ro");
    }
}
