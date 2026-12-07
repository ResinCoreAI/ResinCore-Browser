//! Linux and macOS: every call into `libc` that the crate makes.
//!
//! Compiled and linted for `x86_64-unknown-linux-gnu` and `aarch64-apple-darwin` on the
//! Windows development machine; it has not run on either OS yet (phase-3 design §3 rule 2).

use std::ffi::{CString, OsString};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::ptr;

use libc::c_int;

fn last_error() -> io::Error {
    io::Error::last_os_error()
}

fn cvt(r: c_int) -> io::Result<c_int> {
    if r < 0 { Err(last_error()) } else { Ok(r) }
}

/// Takes ownership of a descriptor the OS just returned to us.
fn owned(fd: c_int) -> io::Result<OwnedFd> {
    let fd = cvt(fd)?;
    // SAFETY: `fd` is a new, open descriptor returned by a successful OS call; nothing else
    // owns it, so `OwnedFd` may close it exactly once.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn set_cloexec(fd: RawFd) -> io::Result<()> {
    // SAFETY: plain fcntl on a descriptor the caller keeps open; no pointers involved.
    cvt(unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) })?;
    Ok(())
}

/// Takes ownership of a descriptor a parent passed to this process.
///
/// The caller (`handle::OsHandle::from_arg`) guarantees each value is adopted at most once per
/// process. Standard streams are refused, the descriptor is checked with `F_GETFD`, and it is
/// marked close-on-exec so it does not leak into grandchildren.
pub(crate) fn adopt_inherited(value: u64) -> io::Result<OwnedFd> {
    let fd = match c_int::try_from(value) {
        Ok(fd) if fd > 2 => fd,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a descriptor value",
            ));
        }
    };
    // SAFETY: F_GETFD only queries the descriptor table; a closed `fd` fails with EBADF.
    cvt(unsafe { libc::fcntl(fd, libc::F_GETFD) })?;
    // SAFETY: `fd` is open (checked above) and was handed over by the parent; the claim
    // registry ensures nothing else in this process owns it.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    set_cloexec(owned.as_raw_fd())?;
    Ok(owned)
}

// ---------------------------------------------------------------------------------------------
// Shared memory

/// A new shared-memory object: the read-write descriptor and, on macOS, a read-only twin that
/// has to be opened before the name is unlinked.
pub(crate) struct ShmCreated {
    pub(crate) rw: OwnedFd,
    pub(crate) ro: Option<OwnedFd>,
}

fn off_t(len: usize) -> io::Result<libc::off_t> {
    libc::off_t::try_from(len)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "length too large"))
}

/// Linux: a sealable `memfd`, sized to `len`, with `F_SEAL_SHRINK | F_SEAL_GROW` so no holder
/// of any descriptor can change its size (a shrink would turn our reads into SIGBUS).
#[cfg(target_os = "linux")]
pub(crate) fn shm_create(len: usize) -> io::Result<ShmCreated> {
    let size = off_t(len)?;
    let name = c"resincore-shm";
    // SAFETY: raw memfd_create syscall (the libc wrapper needs glibc 2.27); `name` is a
    // NUL-terminated static string and the flags are plain integers.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_memfd_create,
            name.as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    let fd = c_int::try_from(fd).map_err(|_| last_error())?;
    let rw = owned(fd)?;
    // SAFETY: ftruncate on our own new descriptor.
    cvt(unsafe { libc::ftruncate(rw.as_raw_fd(), size) })?;
    // SAFETY: fcntl on our own descriptor with integer arguments.
    cvt(unsafe {
        libc::fcntl(
            rw.as_raw_fd(),
            libc::F_ADD_SEALS,
            libc::F_SEAL_SHRINK | libc::F_SEAL_GROW,
        )
    })?;
    Ok(ShmCreated { rw, ro: None })
}

/// macOS: a POSIX shm object under a fresh name (`O_EXCL`), a read-only twin opened before the
/// name is unlinked, then sized. macOS allows only one `ftruncate` on a shm object, so a peer
/// cannot shrink it later.
#[cfg(target_os = "macos")]
pub(crate) fn shm_create(len: usize) -> io::Result<ShmCreated> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let size = off_t(len)?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    for _ in 0..16 {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        // At most 3 + 8 + 1 + 8 + 1 + 8 = 29 bytes: under the 31-byte macOS name limit.
        let name = format!("/pt{:x}.{:x}.{:x}", std::process::id(), n, nanos);
        let cname = CString::new(name)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "bad shm name"))?;
        // SAFETY: `cname` is NUL-terminated; the variadic mode argument is promoted to an int.
        let fd = unsafe {
            libc::shm_open(
                cname.as_ptr(),
                libc::O_RDWR | libc::O_CREAT | libc::O_EXCL,
                0o600 as c_int,
            )
        };
        if fd < 0 {
            let e = last_error();
            if e.raw_os_error() == Some(libc::EEXIST) {
                continue;
            }
            return Err(e);
        }
        let rw = owned(fd);
        // SAFETY: same name, read-only, no create: the mode argument is ignored.
        let ro = owned(unsafe { libc::shm_open(cname.as_ptr(), libc::O_RDONLY, 0 as c_int) });
        // SAFETY: `cname` is NUL-terminated; unlinking only removes the name.
        unsafe { libc::shm_unlink(cname.as_ptr()) };
        let (rw, ro) = (rw?, ro?);
        set_cloexec(rw.as_raw_fd())?;
        set_cloexec(ro.as_raw_fd())?;
        // SAFETY: ftruncate on our own new descriptor.
        cvt(unsafe { libc::ftruncate(rw.as_raw_fd(), size) })?;
        return Ok(ShmCreated { rw, ro: Some(ro) });
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free shared-memory name",
    ))
}

/// Size of the object behind `fd` in bytes.
pub(crate) fn shm_size(fd: &OwnedFd) -> io::Result<u64> {
    let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `st` is valid for writes of one `stat`; fstat fills it on success.
    cvt(unsafe { libc::fstat(fd.as_raw_fd(), st.as_mut_ptr()) })?;
    // SAFETY: fstat succeeded, so `st` is initialized.
    let st = unsafe { st.assume_init() };
    u64::try_from(st.st_size).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad size"))
}

/// Linux: whether the memfd carries `F_SEAL_SHRINK` (required before mapping a region a peer
/// created). Other systems: always `true` (macOS shm objects cannot be resized after creation).
pub(crate) fn shm_size_is_fixed(fd: &OwnedFd) -> io::Result<bool> {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: fcntl query on a descriptor the caller holds.
        let seals = cvt(unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GET_SEALS) })?;
        Ok(seals & libc::F_SEAL_SHRINK != 0)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = fd;
        Ok(true)
    }
}

/// Linux: adds `F_SEAL_FUTURE_WRITE` (no new writable mapping or `write` by anyone; existing
/// mappings keep working) and reopens the memfd read-only through `/proc/self/fd`, so the
/// peer's descriptor cannot even `mprotect` a mapping to writable.
#[cfg(target_os = "linux")]
pub(crate) fn shm_seal_read_only(fd: &OwnedFd) -> io::Result<OwnedFd> {
    // SAFETY: fcntl on a descriptor the caller holds, integer arguments.
    cvt(unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_ADD_SEALS, libc::F_SEAL_FUTURE_WRITE) })?;
    let path = CString::new(format!("/proc/self/fd/{}", fd.as_raw_fd()))
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "bad path"))?;
    // SAFETY: `path` is NUL-terminated; open returns a new descriptor or -1.
    owned(unsafe { libc::open(path.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) })
}

/// A mapped view; unmapped on drop.
#[derive(Debug)]
pub(crate) struct RawMapping {
    ptr: *mut u8,
    len: usize,
}

impl RawMapping {
    /// Start of the view. Valid for `len()` bytes until `self` is dropped.
    pub(crate) fn as_ptr(&self) -> *mut u8 {
        self.ptr
    }

    /// Length of the view.
    pub(crate) fn len(&self) -> usize {
        self.len
    }
}

impl Drop for RawMapping {
    fn drop(&mut self) {
        // SAFETY: `ptr`/`len` are exactly what mmap returned/was given, unmapped only here.
        unsafe { libc::munmap(self.ptr.cast(), self.len) };
    }
}

/// Maps the first `len` bytes, shared. The caller has checked `shm_size(fd) >= len` and that
/// the size cannot shrink (`shm_size_is_fixed`).
pub(crate) fn shm_map(fd: &OwnedFd, len: usize, writable: bool) -> io::Result<RawMapping> {
    let prot = if writable {
        libc::PROT_READ | libc::PROT_WRITE
    } else {
        libc::PROT_READ
    };
    // SAFETY: a fresh mapping at a kernel-chosen address (null hint) of `len > 0` bytes; the
    // kernel checks `prot` against the descriptor's mode and seals.
    let p = unsafe {
        libc::mmap(
            ptr::null_mut(),
            len,
            prot,
            libc::MAP_SHARED,
            fd.as_raw_fd(),
            0,
        )
    };
    if p == libc::MAP_FAILED {
        return Err(last_error());
    }
    Ok(RawMapping { ptr: p.cast(), len })
}

// ---------------------------------------------------------------------------------------------
// Pipes

/// A connected `AF_UNIX` stream socket pair, close-on-exec, with SIGPIPE suppressed.
pub(crate) fn socket_pair() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds: [c_int; 2] = [-1, -1];
    #[cfg(target_os = "linux")]
    let ty = libc::SOCK_STREAM | libc::SOCK_CLOEXEC;
    #[cfg(not(target_os = "linux"))]
    let ty = libc::SOCK_STREAM;
    // SAFETY: `fds` is valid for writes of two ints.
    cvt(unsafe { libc::socketpair(libc::AF_UNIX, ty, 0, fds.as_mut_ptr()) })?;
    let [a, b] = fds;
    let a = owned(a)?;
    let b = owned(b)?;
    #[cfg(not(target_os = "linux"))]
    for fd in [&a, &b] {
        set_cloexec(fd.as_raw_fd())?;
        let one: c_int = 1;
        // SAFETY: `one` is a valid int for the duration of the call; size matches.
        cvt(unsafe {
            libc::setsockopt(
                fd.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_NOSIGPIPE,
                (&raw const one).cast(),
                size_of::<c_int>() as libc::socklen_t,
            )
        })?;
    }
    Ok((a, b))
}

/// Reads from the socket. `Ok(None)` only when `nonblocking` and nothing is ready; `Ok(Some(0))`
/// is end of stream.
pub(crate) fn sock_recv(
    fd: &OwnedFd,
    buf: &mut [u8],
    nonblocking: bool,
) -> io::Result<Option<usize>> {
    if buf.is_empty() {
        return Ok(Some(0));
    }
    let flags = if nonblocking { libc::MSG_DONTWAIT } else { 0 };
    loop {
        // SAFETY: `buf` is valid for writes of `buf.len()` bytes.
        let n = unsafe { libc::recv(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), flags) };
        if n >= 0 {
            return Ok(Some((n as usize).min(buf.len())));
        }
        let e = last_error();
        match e.raw_os_error() {
            Some(libc::EINTR) => continue,
            Some(code) if nonblocking && (code == libc::EAGAIN || code == libc::EWOULDBLOCK) => {
                return Ok(None);
            }
            _ => return Err(e),
        }
    }
}

/// Writes some of `buf`; returns how many bytes were taken.
pub(crate) fn sock_send(fd: &OwnedFd, buf: &[u8]) -> io::Result<usize> {
    #[cfg(target_os = "linux")]
    let flags = libc::MSG_NOSIGNAL;
    #[cfg(not(target_os = "linux"))]
    let flags = 0;
    loop {
        // SAFETY: `buf` is valid for reads of `buf.len()` bytes.
        let n = unsafe { libc::send(fd.as_raw_fd(), buf.as_ptr().cast(), buf.len(), flags) };
        if n >= 0 {
            return Ok(n as usize);
        }
        let e = last_error();
        if e.raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        return Err(e);
    }
}

// ---------------------------------------------------------------------------------------------
// Processes

/// Highest descriptor number (exclusive) the child-side fallback marks close-on-exec.
fn fd_scan_limit() -> c_int {
    // SAFETY: sysconf has no preconditions.
    let n = unsafe { libc::sysconf(libc::_SC_OPEN_MAX) };
    c_int::try_from(n).unwrap_or(65_536).clamp(256, 65_536)
}

/// Writes all of `data` to the file at `path` (opened write-only). Async-signal-safe: only
/// `open`, `write` and `close`, and errors carry a raw OS code (no allocation).
#[cfg(target_os = "linux")]
fn write_proc_file(path: &std::ffi::CStr, data: &[u8]) -> io::Result<()> {
    // SAFETY: `path` is NUL-terminated; no O_CREAT, so no mode argument is needed.
    let fd = unsafe { libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `data` is valid for reads of `data.len()` bytes; `fd` was just opened.
    let n = unsafe { libc::write(fd, data.as_ptr().cast(), data.len()) };
    let result = if n < 0 {
        Err(io::Error::last_os_error())
    } else if n as usize != data.len() {
        Err(io::Error::from_raw_os_error(libc::EIO))
    } else {
        Ok(())
    };
    // SAFETY: `fd` is open and closed exactly once.
    unsafe { libc::close(fd) };
    result
}

/// Child side, after fork: enters new user, network and IPC namespaces in one `unshare` (so
/// a refusal leaves the child unchanged) and maps only `uid`/`gid` to themselves. `Ok(false)`
/// if `unshare` was refused (the child runs without namespaces and `resincore_sandbox::lockdown`
/// reports it). Once inside, failing to write the maps is an error. Async-signal-safe.
#[cfg(target_os = "linux")]
fn enter_namespaces(uid_map: &[u8], gid_map: &[u8]) -> io::Result<bool> {
    // SAFETY: unshare takes only flags; it changes nothing if it fails.
    let r = unsafe { libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNET | libc::CLONE_NEWIPC) };
    if r != 0 {
        return Ok(false);
    }
    write_proc_file(c"/proc/self/setgroups", b"deny")?;
    write_proc_file(c"/proc/self/uid_map", uid_map)?;
    write_proc_file(c"/proc/self/gid_map", gid_map)?;
    Ok(true)
}

/// Whether a child can enter the namespaces of `enter_namespaces` with these maps. Some
/// kernels let `unshare` succeed and refuse the maps afterwards (Ubuntu's AppArmor restriction
/// on unprivileged user namespaces), which would fail every sandboxed spawn; a forked probe
/// tries once per process and the spawns skip the namespaces if it failed.
#[cfg(target_os = "linux")]
fn namespaces_usable(uid_map: &[u8], gid_map: &[u8]) -> bool {
    static USABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *USABLE.get_or_init(|| {
        // SAFETY: the child only runs `enter_namespaces` (async-signal-safe, on buffers
        // allocated before the fork) and `_exit`; it never returns into Rust code.
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            let code = match enter_namespaces(uid_map, gid_map) {
                Ok(true) => 0,
                _ => 1,
            };
            // SAFETY: ends the probe child at once, without running destructors or atexit
            // handlers that belong to the parent.
            unsafe { libc::_exit(code) };
        }
        if pid < 0 {
            return false;
        }
        let mut status: c_int = 0;
        loop {
            // SAFETY: waits for exactly the child forked above; `status` is a valid out-pointer.
            let r = unsafe { libc::waitpid(pid, &mut status, 0) };
            if r == pid {
                break;
            }
            if r < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return false;
        }
        libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0
    })
}

/// Spawns `exe` with std's `Command`, giving the child exactly `pass` as descriptors 3, 4, …
/// (in order) and marking every other descriptor above 2 close-on-exec in the child. With
/// `namespaces` (Linux only; ignored on macOS) the child first tries to enter new namespaces
/// (see `enter_namespaces`).
pub(crate) fn spawn(
    exe: &Path,
    args: &[OsString],
    env: &[(OsString, OsString)],
    pass: &[&OwnedFd],
    inherit_stdio: bool,
    namespaces: bool,
) -> io::Result<Child> {
    // The id maps are formatted before the fork: the child may not allocate.
    #[cfg(target_os = "linux")]
    let id_maps = if namespaces {
        // SAFETY: getuid/getgid have no preconditions and cannot fail.
        let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
        let uid_map = format!("{uid} {uid} 1\n").into_bytes();
        let gid_map = format!("{gid} {gid} 1\n").into_bytes();
        namespaces_usable(&uid_map, &gid_map).then_some((uid_map, gid_map))
    } else {
        None
    };
    #[cfg(not(target_os = "linux"))]
    let _ = namespaces;
    let first_free = c_int::try_from(3 + pass.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "too many handles"))?;
    // Copies numbered at or above `first_free`, so the dup2 targets 3.. never clobber a source.
    let mut copies = Vec::with_capacity(pass.len());
    for fd in pass {
        // SAFETY: F_DUPFD_CLOEXEC on a descriptor the caller holds; returns a new descriptor.
        copies.push(owned(unsafe {
            libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, first_free)
        })?);
    }
    // std's `Command` opens a close-on-exec pipe before forking to report exec errors. If it
    // landed on one of the targets 3.., our dup2 would replace it and an exec failure would be
    // reported as success. Occupy every free target number with a close-on-exec placeholder
    // until the spawn returns, so std's pipe gets a number outside 3..first_free.
    let mut placeholders = Vec::new();
    if let Some(any) = copies.first() {
        for target in 3..first_free {
            // SAFETY: F_GETFD only queries the descriptor table; EBADF means `target` is free.
            if unsafe { libc::fcntl(target, libc::F_GETFD) } < 0 {
                // SAFETY: F_DUPFD_CLOEXEC on our own copy; returns the lowest free number at or
                // above `target` (exactly `target` unless another thread just took it).
                placeholders.push(owned(unsafe {
                    libc::fcntl(any.as_raw_fd(), libc::F_DUPFD_CLOEXEC, target)
                })?);
            }
        }
    }
    let sources: Vec<c_int> = copies.iter().map(AsRawFd::as_raw_fd).collect();
    let limit = fd_scan_limit();
    let mut cmd = Command::new(exe);
    cmd.args(args);
    for (k, v) in env {
        cmd.env(k, v);
    }
    if inherit_stdio {
        cmd.stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
    } else {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
    }
    let hook = move || -> io::Result<()> {
        #[cfg(target_os = "linux")]
        {
            if let Some((uid_map, gid_map)) = &id_maps {
                // The probe succeeded, so a refusal here is unexpected; it is still not fatal.
                let _entered = enter_namespaces(uid_map, gid_map)?;
            }
        }
        for (target, &src) in (3..).zip(sources.iter()) {
            // SAFETY: async-signal-safe dup2 between two descriptors open in the child; `src` is
            // never equal to `target` (copies are >= first_free > target), so FD_CLOEXEC is
            // cleared on `target`.
            if unsafe { libc::dup2(src, target) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        mark_cloexec_from(first_free, limit);
        Ok(())
    };
    // SAFETY: the hook runs between fork and exec; it only calls async-signal-safe functions
    // (unshare, open, write, close, dup2, fcntl, close_range/syscall) and reads `sources` and
    // `id_maps`, which were allocated before the fork; it allocates nothing.
    unsafe { cmd.pre_exec(hook) };
    let child = cmd.spawn();
    drop(placeholders);
    drop(copies);
    child
}

/// Child side, after fork: marks every descriptor `>= first` close-on-exec. Async-signal-safe.
fn mark_cloexec_from(first: c_int, limit: c_int) {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: close_range(first, ~0, CLOSE_RANGE_CLOEXEC) only changes descriptor flags;
        // older kernels fail with ENOSYS/EINVAL and we fall back to the loop below.
        let r = unsafe {
            libc::syscall(
                libc::SYS_close_range,
                first as libc::c_uint,
                libc::c_uint::MAX,
                libc::CLOSE_RANGE_CLOEXEC,
            )
        };
        if r == 0 {
            return;
        }
    }
    for fd in first..limit {
        // SAFETY: fcntl on a possibly closed descriptor fails harmlessly with EBADF.
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
}

// ---- Memory (phase-3 design §16.3) ------------------------------------------------------

/// Bytes of one memory page.
#[cfg(target_os = "linux")]
pub(crate) fn page_size() -> u64 {
    // SAFETY: sysconf has no preconditions.
    let n = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    u64::try_from(n).ok().filter(|n| *n > 0).unwrap_or(4096)
}

/// Physical footprint of process `pid` (ADR 0012: `phys_footprint`). `task_info` would need the
/// child's task port (`task_for_pid`, an entitlement); `proc_pid_rusage` works for processes of
/// the same user.
#[cfg(target_os = "macos")]
pub(crate) fn process_footprint(pid: u32) -> io::Result<u64> {
    let pid = c_int::try_from(pid).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
    // SAFETY: `info` is a local buffer of the struct the `RUSAGE_INFO_V2` flavour fills; the
    // kernel writes at most its size.
    let r = unsafe {
        libc::proc_pid_rusage(
            pid,
            libc::RUSAGE_INFO_V2,
            info.as_mut_ptr().cast::<libc::rusage_info_t>(),
        )
    };
    if r != 0 {
        return Err(last_error());
    }
    // SAFETY: zero-initialized (every field is an integer or byte array, valid when zero) and
    // filled by the successful call above.
    Ok(unsafe { info.assume_init() }.ri_phys_footprint)
}

/// Physical memory of the machine (bytes): `hw.memsize`.
#[cfg(target_os = "macos")]
pub(crate) fn physical_memory() -> io::Result<u64> {
    let mut value: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    // SAFETY: the name is NUL-terminated; `value` is a local `u64` and `len` its size, so the
    // kernel writes at most 8 bytes; no new value is set (null pointer, length 0).
    let r = unsafe {
        libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&raw mut value).cast::<libc::c_void>(),
            &mut len,
            ptr::null_mut(),
            0,
        )
    };
    if r != 0 {
        return Err(last_error());
    }
    if len != std::mem::size_of::<u64>() {
        return Err(io::Error::other("unexpected size of hw.memsize"));
    }
    Ok(value)
}
