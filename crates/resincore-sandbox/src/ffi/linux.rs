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
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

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

// ---------------------------------------------------------------------------------------------
// Denied-call logging (`SECCOMP_LOG_ENV`): the trap program sends `SIGSYS` instead of returning
// `EPERM`; this handler names the call on stderr and then makes it return `-EPERM`, so the
// process sees exactly what the plain program gives it.

/// Most denied calls written to stderr per process (a loop that retries a denied call must not
/// flood the log).
const MAX_DENIED_LOGS: u32 = 64;
/// Denied calls seen so far.
static DENIED_SEEN: AtomicU32 = AtomicU32::new(0);
/// The role name the handler prints, set once before the handler is installed.
static ROLE: OnceLock<&'static [u8]> = OnceLock::new();
/// Offset of `si_syscall` in a 64-bit Linux `siginfo_t`: `si_signo`, `si_errno`, `si_code`
/// (12 bytes), the union at 16, and in its `_sigsys` member `_call_addr` (8 bytes) before it.
const SI_SYSCALL_OFFSET: usize = 24;
/// Length of the log line buffer.
const LINE: usize = 96;

/// Appends `s` to `buf` at `len` (cut at the end of `buf`); returns the new length.
fn put_bytes(buf: &mut [u8; LINE], mut len: usize, s: &[u8]) -> usize {
    for &b in s {
        let Some(slot) = buf.get_mut(len) else {
            break;
        };
        *slot = b;
        len += 1;
    }
    len
}

/// Appends the decimal digits of `n` to `buf` at `len`; returns the new length.
fn put_decimal(buf: &mut [u8; LINE], len: usize, n: i32) -> usize {
    let mut digits = [0u8; 12];
    let mut count = 0;
    let mut v = n.unsigned_abs();
    while count < digits.len() {
        digits[count] = b'0' + (v % 10) as u8;
        count += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    let len = if n < 0 {
        put_bytes(buf, len, b"-")
    } else {
        len
    };
    digits[..count].reverse();
    put_bytes(buf, len, &digits[..count])
}

/// Sets the return value of the system call the thread of `context` was trapped in.
///
/// # Safety
/// `context` must be the `ucontext_t` a `SA_SIGINFO` handler was given, while it runs.
#[cfg(target_arch = "x86_64")]
unsafe fn set_syscall_result(context: *mut libc::c_void, value: i64) {
    let uc = context.cast::<libc::ucontext_t>();
    // SAFETY: the caller passes the live `ucontext_t` of the interrupted thread; RAX carries
    // the system call's result when the handler returns.
    unsafe { (*uc).uc_mcontext.gregs[libc::REG_RAX as usize] = value };
}

/// Sets the return value of the system call the thread of `context` was trapped in.
///
/// # Safety
/// `context` must be the `ucontext_t` a `SA_SIGINFO` handler was given, while it runs.
#[cfg(target_arch = "aarch64")]
unsafe fn set_syscall_result(context: *mut libc::c_void, value: i64) {
    let uc = context.cast::<libc::ucontext_t>();
    // SAFETY: as on x86-64; on aarch64 the result goes in x0.
    unsafe { (*uc).uc_mcontext.regs[0] = value as u64 };
}

/// Other architectures have no filter at all (`seccomp::program_with` fails), so no trap.
///
/// # Safety
/// None needed; kept `unsafe` like the other variants.
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
unsafe fn set_syscall_result(_context: *mut libc::c_void, _value: i64) {}

/// The `SIGSYS` handler: async-signal-safe (an atomic counter, a stack buffer, `write(2)`).
extern "C" fn on_denied_call(
    _signal: libc::c_int,
    info: *mut libc::siginfo_t,
    context: *mut libc::c_void,
) {
    let number = if info.is_null() {
        -1
    } else {
        // SAFETY: the kernel passes a valid `siginfo_t` (128 bytes) to a SA_SIGINFO handler;
        // for a seccomp SIGSYS, `si_syscall` is the 32-bit int at SI_SYSCALL_OFFSET. Read
        // unaligned to assume nothing.
        unsafe {
            info.cast::<u8>()
                .add(SI_SYSCALL_OFFSET)
                .cast::<i32>()
                .read_unaligned()
        }
    };
    if DENIED_SEEN.fetch_add(1, Ordering::Relaxed) < MAX_DENIED_LOGS {
        let mut buf = [0u8; LINE];
        let mut len = put_bytes(&mut buf, 0, b"resincore-sandbox: ");
        len = put_bytes(&mut buf, len, ROLE.get().copied().unwrap_or(b"child"));
        len = put_bytes(&mut buf, len, b" denied system call ");
        len = put_decimal(&mut buf, len, number);
        len = put_bytes(&mut buf, len, b"\n");
        // SAFETY: `buf` is a live stack buffer of at least `len` bytes; `write` is
        // async-signal-safe and allowed by both filters. A failed write is ignored.
        unsafe { libc::write(2, buf.as_ptr().cast(), len) };
    }
    if !context.is_null() {
        // SAFETY: `context` is the `ucontext_t` the kernel gave this SA_SIGINFO handler. The
        // trapped call then returns -EPERM, which the C library turns into -1 with
        // `errno = EPERM`, as the plain program's SECCOMP_RET_ERRNO does.
        unsafe { set_syscall_result(context, -i64::from(libc::EPERM)) };
    }
}

/// Installs the `SIGSYS` handler of the trap program for a process of role `role` (the name
/// in the log line). Call before installing the filter.
pub(crate) fn install_denied_call_logger(role: &'static str) -> io::Result<()> {
    let _ = ROLE.set(role.as_bytes());
    let handler: extern "C" fn(libc::c_int, *mut libc::siginfo_t, *mut libc::c_void) =
        on_denied_call;
    // SAFETY: an all-zero `sigaction` is a valid value (no handler, empty mask, no flags, no
    // restorer); the fields that matter are set below.
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = handler as libc::sighandler_t;
    // SA_NODEFER: a denied call made by another handler that interrupted this one is still
    // handled.
    action.sa_flags = libc::SA_SIGINFO | libc::SA_NODEFER;
    // SAFETY: `action.sa_mask` is a valid `sigset_t` in the local.
    unsafe { libc::sigemptyset(&mut action.sa_mask) };
    // SAFETY: `action` is fully initialized and outlives the call; the old action is not
    // asked for (null).
    let r = unsafe { libc::sigaction(libc::SIGSYS, &action, ptr::null_mut()) };
    if r != 0 {
        return Err(last_error());
    }
    Ok(())
}
