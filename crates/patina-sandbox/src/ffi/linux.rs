//! Linux: `no_new_privs`, Landlock and seccomp-bpf through raw system calls (`libc` only, no
//! wrapper crates).
//!
//! Every function takes safe types (paths, slices, integers) and returns `io::Result`. The
//! filter itself is built in safe code (`seccomp.rs`); the Landlock access masks are chosen in
//! `linux.rs`.

use std::fs::OpenOptions;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::ptr;

use crate::seccomp::SockFilter;

/// `LANDLOCK_CREATE_RULESET_VERSION`: return the ABI version instead of a ruleset.
const LANDLOCK_CREATE_RULESET_VERSION: libc::c_ulong = 1;
/// `LANDLOCK_RULE_PATH_BENEATH`.
const LANDLOCK_RULE_PATH_BENEATH: libc::c_ulong = 1;

/// `struct landlock_ruleset_attr` as of ABI 6. Older kernels accept the longer struct as long
/// as the fields they do not know are zero.
#[repr(C)]
struct RulesetAttr {
    handled_access_fs: u64,
    handled_access_net: u64,
    scoped: u64,
}

/// `struct landlock_path_beneath_attr` (packed in the kernel headers).
#[repr(C, packed)]
struct PathBeneathAttr {
    allowed_access: u64,
    parent_fd: i32,
}

fn last_error() -> io::Error {
    io::Error::last_os_error()
}

/// Sets `no_new_privs` for the calling thread (seccomp synchronization copies it to the
/// others): no set-uid or file capabilities on `execve`, required for unprivileged
/// seccomp and Landlock.
pub(crate) fn set_no_new_privs() -> io::Result<()> {
    let one: libc::c_ulong = 1;
    let zero: libc::c_ulong = 0;
    // SAFETY: `prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0)` takes only integers and touches no
    // memory of this process.
    let r = unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, one, zero, zero, zero) };
    if r != 0 {
        return Err(last_error());
    }
    Ok(())
}

/// The Landlock ABI version of the running kernel, or `None` if Landlock is not built in, not
/// enabled at boot, or the call is filtered by a container's own seccomp profile.
pub(crate) fn landlock_abi() -> io::Result<Option<u32>> {
    let attr: *const RulesetAttr = ptr::null();
    let size: libc::size_t = 0;
    // SAFETY: with the VERSION flag, a null attribute pointer and a zero size, the kernel
    // reads no memory and returns the ABI version or an error.
    let r = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            attr,
            size,
            LANDLOCK_CREATE_RULESET_VERSION,
        )
    };
    if r >= 0 {
        return Ok(Some(u32::try_from(r).unwrap_or(u32::MAX)));
    }
    let e = last_error();
    match e.raw_os_error() {
        Some(libc::ENOSYS | libc::EOPNOTSUPP | libc::EPERM) => Ok(None),
        _ => Err(e),
    }
}

/// A Landlock ruleset being built; nothing is enforced until [`restrict_self`].
///
/// [`restrict_self`]: Ruleset::restrict_self
pub(crate) struct Ruleset(OwnedFd);

impl Ruleset {
    /// A ruleset that handles (denies unless a rule allows) the given access rights. Every
    /// mask must only hold rights the running ABI knows.
    pub(crate) fn create(fs: u64, net: u64, scoped: u64) -> io::Result<Self> {
        let attr = RulesetAttr {
            handled_access_fs: fs,
            handled_access_net: net,
            scoped,
        };
        let size: libc::size_t = std::mem::size_of::<RulesetAttr>();
        let flags: libc::c_ulong = 0;
        // SAFETY: `attr` is a live, fully initialized struct of `size` bytes; the kernel
        // copies it and returns a new descriptor or an error.
        let r = unsafe {
            libc::syscall(
                libc::SYS_landlock_create_ruleset,
                &attr as *const RulesetAttr,
                size,
                flags,
            )
        };
        if r < 0 {
            return Err(last_error());
        }
        let fd = i32::try_from(r).map_err(|_| io::Error::other("descriptor out of range"))?;
        // SAFETY: the kernel just returned this descriptor to us; nothing else owns it.
        Ok(Ruleset(unsafe { OwnedFd::from_raw_fd(fd) }))
    }

    /// Allows `access` on everything beneath the directory `dir`. A missing directory fails
    /// with `NotFound`, a file with `NotADirectory`.
    pub(crate) fn allow_beneath(&self, dir: &Path, access: u64) -> io::Result<()> {
        // `O_PATH` needs no read permission on `dir` and opens nothing for I/O; std adds
        // `O_CLOEXEC`.
        let dir = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_DIRECTORY)
            .open(dir)?;
        let attr = PathBeneathAttr {
            allowed_access: access,
            parent_fd: dir.as_raw_fd(),
        };
        let flags: libc::c_ulong = 0;
        // SAFETY: the ruleset descriptor and `dir` are open for the whole call; `attr` is a
        // live, initialized struct of the layout the kernel expects for this rule type.
        let r = unsafe {
            libc::syscall(
                libc::SYS_landlock_add_rule,
                self.0.as_raw_fd(),
                LANDLOCK_RULE_PATH_BENEATH,
                &attr as *const PathBeneathAttr,
                flags,
            )
        };
        if r != 0 {
            return Err(last_error());
        }
        Ok(())
    }

    /// Enforces the ruleset on the calling thread and the threads and processes it creates
    /// from now on. Needs `no_new_privs`.
    pub(crate) fn restrict_self(self) -> io::Result<()> {
        let flags: libc::c_ulong = 0;
        // SAFETY: an integer descriptor we own (open for the whole call) and zero flags.
        let r =
            unsafe { libc::syscall(libc::SYS_landlock_restrict_self, self.0.as_raw_fd(), flags) };
        if r != 0 {
            return Err(last_error());
        }
        Ok(())
    }
}

/// Installs `program` as a seccomp filter on every thread of the process
/// (`SECCOMP_FILTER_FLAG_TSYNC`). Needs `no_new_privs`.
pub(crate) fn seccomp_install(program: &[SockFilter]) -> io::Result<()> {
    let mut filter: Vec<libc::sock_filter> = program
        .iter()
        .map(|i| libc::sock_filter {
            code: i.code,
            jt: i.jt,
            jf: i.jf,
            k: i.k,
        })
        .collect();
    // BPF_MAXINSNS
    if filter.is_empty() || filter.len() > 4096 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "seccomp program length out of range",
        ));
    }
    let prog = libc::sock_fprog {
        len: u16::try_from(filter.len()).unwrap_or(u16::MAX),
        filter: filter.as_mut_ptr(),
    };
    let op: libc::c_ulong = libc::SECCOMP_SET_MODE_FILTER.into();
    let flags: libc::c_ulong = libc::SECCOMP_FILTER_FLAG_TSYNC;
    // SAFETY: `prog` points at `len` initialized instructions in `filter`, which outlives the
    // call; the kernel copies and verifies the program before installing it.
    let r = unsafe {
        libc::syscall(
            libc::SYS_seccomp,
            op,
            flags,
            &prog as *const libc::sock_fprog,
        )
    };
    match r {
        0 => Ok(()),
        r if r < 0 => Err(last_error()),
        // With TSYNC, a positive result is the id of a thread that could not be synchronized.
        tid => Err(io::Error::other(format!(
            "thread {tid} could not take the seccomp filter"
        ))),
    }
}
