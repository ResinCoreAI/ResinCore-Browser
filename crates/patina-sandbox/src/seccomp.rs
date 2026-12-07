//! The seccomp-bpf allowlists of the renderer and the network process (Linux; phase-3 design
//! §14, ARCHITECTURE §5), written by hand as classic BPF.
//!
//! Layout of a program: check the architecture (anything else is killed, which also stops the
//! x32 ABI on x86-64), load the system call number, then one `jeq nr / ret ALLOW` pair per
//! allowed call and a few small blocks that also look at one argument. Everything else
//! returns `EPERM`, so a blocked call fails like any other permission error instead of
//! killing the process. Each block only jumps forward within itself, so no jump offset can
//! overflow however long the lists grow.

use std::io;

use crate::Role;

/// One classic BPF instruction (`struct sock_filter`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SockFilter {
    pub(crate) code: u16,
    pub(crate) jt: u8,
    pub(crate) jf: u8,
    pub(crate) k: u32,
}

/// `BPF_LD | BPF_W | BPF_ABS`.
const LD_W_ABS: u16 = 0x20;
/// `BPF_JMP | BPF_JEQ | BPF_K`.
const JEQ_K: u16 = 0x15;
/// `BPF_JMP | BPF_JGE | BPF_K`.
#[cfg(target_arch = "x86_64")]
const JGE_K: u16 = 0x35;
/// `BPF_JMP | BPF_JSET | BPF_K`.
const JSET_K: u16 = 0x45;
/// `BPF_RET | BPF_K`.
const RET_K: u16 = 0x06;

const RET_ALLOW: u32 = 0x7fff_0000;
const RET_KILL_PROCESS: u32 = 0x8000_0000;
const RET_ERRNO: u32 = 0x0005_0000;
/// `SECCOMP_RET_TRAP`: the call is not made; the thread gets `SIGSYS` (diagnostics mode).
const RET_TRAP: u32 = 0x0003_0000;
const EPERM: u32 = 1;
const ENOSYS: u32 = 38;

/// Offsets in `struct seccomp_data`: `nr`, `arch`, then `args[6]` (64-bit each) after the
/// 64-bit instruction pointer. Arguments are compared on their low 32 bits (little-endian).
const OFF_NR: u32 = 0;
const OFF_ARCH: u32 = 4;
const fn off_arg(i: u32) -> u32 {
    16 + 8 * i
}

#[cfg(target_arch = "x86_64")]
const AUDIT_ARCH: u32 = 0xC000_003E;
#[cfg(target_arch = "aarch64")]
const AUDIT_ARCH: u32 = 0xC000_00B7;

/// First x32 system call number on x86-64 (`__X32_SYSCALL_BIT`).
#[cfg(target_arch = "x86_64")]
const X32_SYSCALL_BIT: u32 = 0x4000_0000;

const CLONE_THREAD: u32 = 0x0001_0000;
const AT_EMPTY_PATH: u32 = 0x1000;
const TCGETS: u32 = 0x5401;
const FIONREAD: u32 = 0x541B;
const FIONBIO: u32 = 0x5421;
const PR_SET_NAME: u32 = 15;
const PR_GET_NAME: u32 = 16;

fn nr(n: libc::c_long) -> u32 {
    n as u32
}

/// Calls both roles need: I/O on descriptors that are already open, memory, signals, threads
/// (through the `clone` block), futexes, time, randomness and exit.
fn common() -> Vec<u32> {
    let mut v = vec![
        nr(libc::SYS_read),
        nr(libc::SYS_write),
        nr(libc::SYS_readv),
        nr(libc::SYS_writev),
        nr(libc::SYS_pread64),
        nr(libc::SYS_pwrite64),
        nr(libc::SYS_close),
        nr(libc::SYS_fstat),
        nr(libc::SYS_lseek),
        nr(libc::SYS_mmap),
        nr(libc::SYS_munmap),
        nr(libc::SYS_mprotect),
        nr(libc::SYS_mremap),
        nr(libc::SYS_madvise),
        nr(libc::SYS_brk),
        nr(libc::SYS_rt_sigaction),
        nr(libc::SYS_rt_sigprocmask),
        nr(libc::SYS_rt_sigreturn),
        nr(libc::SYS_sigaltstack),
        nr(libc::SYS_futex),
        nr(libc::SYS_sched_yield),
        nr(libc::SYS_sched_getaffinity),
        nr(libc::SYS_nanosleep),
        nr(libc::SYS_clock_nanosleep),
        nr(libc::SYS_clock_gettime),
        nr(libc::SYS_clock_getres),
        nr(libc::SYS_gettimeofday),
        nr(libc::SYS_getpid),
        nr(libc::SYS_gettid),
        nr(libc::SYS_getuid),
        nr(libc::SYS_geteuid),
        nr(libc::SYS_getgid),
        nr(libc::SYS_getegid),
        nr(libc::SYS_exit),
        nr(libc::SYS_exit_group),
        nr(libc::SYS_set_robust_list),
        nr(libc::SYS_set_tid_address),
        nr(libc::SYS_rseq),
        nr(libc::SYS_membarrier),
        nr(libc::SYS_restart_syscall),
        nr(libc::SYS_getrandom),
        nr(libc::SYS_ppoll),
        nr(libc::SYS_epoll_pwait),
        nr(libc::SYS_epoll_ctl),
        nr(libc::SYS_epoll_create1),
        nr(libc::SYS_eventfd2),
        nr(libc::SYS_pipe2),
        nr(libc::SYS_fcntl),
        nr(libc::SYS_dup),
        nr(libc::SYS_dup3),
        nr(libc::SYS_recvfrom),
        nr(libc::SYS_sendto),
        nr(libc::SYS_recvmsg),
        nr(libc::SYS_sendmsg),
        nr(libc::SYS_shutdown),
        nr(libc::SYS_memfd_create),
        nr(libc::SYS_ftruncate),
        nr(libc::SYS_uname),
    ];
    #[cfg(target_arch = "x86_64")]
    v.extend([
        nr(libc::SYS_poll),
        nr(libc::SYS_epoll_wait),
        nr(libc::SYS_getrlimit),
    ]);
    v
}

/// What the network process needs on top: sockets, and files (Landlock limits which).
fn network() -> Vec<u32> {
    let mut v = vec![
        nr(libc::SYS_socket),
        nr(libc::SYS_socketpair),
        nr(libc::SYS_connect),
        nr(libc::SYS_bind),
        nr(libc::SYS_listen),
        nr(libc::SYS_getsockname),
        nr(libc::SYS_getpeername),
        nr(libc::SYS_setsockopt),
        nr(libc::SYS_getsockopt),
        nr(libc::SYS_sendmmsg),
        nr(libc::SYS_recvmmsg),
        nr(libc::SYS_openat),
        nr(libc::SYS_newfstatat),
        nr(libc::SYS_statx),
        nr(libc::SYS_readlinkat),
        nr(libc::SYS_faccessat),
        nr(libc::SYS_faccessat2),
        nr(libc::SYS_getdents64),
        nr(libc::SYS_mkdirat),
        nr(libc::SYS_unlinkat),
        nr(libc::SYS_renameat2),
        nr(libc::SYS_fsync),
        nr(libc::SYS_fdatasync),
        nr(libc::SYS_flock),
        nr(libc::SYS_getcwd),
        nr(libc::SYS_sysinfo),
    ];
    #[cfg(target_arch = "x86_64")]
    v.extend([
        nr(libc::SYS_open),
        nr(libc::SYS_stat),
        nr(libc::SYS_lstat),
        nr(libc::SYS_access),
        nr(libc::SYS_readlink),
        nr(libc::SYS_mkdir),
        nr(libc::SYS_rmdir),
        nr(libc::SYS_unlink),
        nr(libc::SYS_rename),
        nr(libc::SYS_renameat),
    ]);
    v
}

fn ld(offset: u32) -> SockFilter {
    SockFilter {
        code: LD_W_ABS,
        jt: 0,
        jf: 0,
        k: offset,
    }
}

fn jump(code: u16, k: u32, jt: u8, jf: u8) -> SockFilter {
    SockFilter { code, jt, jf, k }
}

fn ret(k: u32) -> SockFilter {
    SockFilter {
        code: RET_K,
        jt: 0,
        jf: 0,
        k,
    }
}

/// `nr` is allowed.
fn allow(p: &mut Vec<SockFilter>, nr: u32) {
    p.push(jump(JEQ_K, nr, 0, 1));
    p.push(ret(RET_ALLOW));
}

/// `nr` fails with `errno`.
fn errno(p: &mut Vec<SockFilter>, nr: u32, errno: u32) {
    p.push(jump(JEQ_K, nr, 0, 1));
    p.push(ret(RET_ERRNO | errno));
}

/// `nr` is allowed when argument `arg` has every bit of `mask` set, else denied (`deny`).
fn allow_if_bits(p: &mut Vec<SockFilter>, nr: u32, arg: u32, mask: u32, deny: u32) {
    // Block after the first jump: ld, jset, ret allow, ret deny.
    p.push(jump(JEQ_K, nr, 0, 4));
    p.push(ld(off_arg(arg)));
    p.push(jump(JSET_K, mask, 0, 1));
    p.push(ret(RET_ALLOW));
    p.push(ret(deny));
}

/// `nr` is allowed when argument `arg` is one of `values` (at most 250), else denied (`deny`).
fn allow_if_arg_in(p: &mut Vec<SockFilter>, nr: u32, arg: u32, values: &[u32], deny: u32) {
    let n = values.len();
    // Block after the first jump: ld, one jeq per value, ret errno, ret allow.
    let block = u8::try_from(n + 3).unwrap_or(u8::MAX);
    p.push(jump(JEQ_K, nr, 0, block));
    p.push(ld(off_arg(arg)));
    for (i, &v) in values.iter().enumerate() {
        // Skip the remaining comparisons and the `ret errno` to reach `ret allow`.
        let to_allow = u8::try_from(n - i).unwrap_or(u8::MAX);
        p.push(jump(JEQ_K, v, to_allow, 0));
    }
    p.push(ret(deny));
    p.push(ret(RET_ALLOW));
}

/// The filter for `role`; `pid` is this process (the only target `tgkill` may signal). A
/// denied call fails with `EPERM`.
#[cfg(test)]
pub(crate) fn program(role: Role, pid: u32) -> io::Result<Vec<SockFilter>> {
    program_with(role, pid, false)
}

/// The filter for `role` (`pid` as in `program`). A denied call fails with `EPERM`; with
/// `trap`, every denial but the one of a new process (`clone`, see below) is
/// `SECCOMP_RET_TRAP` instead (the `SIGSYS` handler of `ffi` logs the
/// call and makes it fail with `EPERM`, so the process sees the same result;
/// `SECCOMP_LOG_ENV`).
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub(crate) fn program_with(role: Role, pid: u32, trap: bool) -> io::Result<Vec<SockFilter>> {
    let deny = if trap { RET_TRAP } else { RET_ERRNO | EPERM };
    let mut p = vec![
        ld(OFF_ARCH),
        jump(JEQ_K, AUDIT_ARCH, 1, 0),
        ret(RET_KILL_PROCESS),
        ld(OFF_NR),
    ];
    #[cfg(target_arch = "x86_64")]
    {
        p.push(jump(JGE_K, X32_SYSCALL_BIT, 0, 1));
        p.push(ret(RET_KILL_PROCESS));
    }
    for n in common() {
        allow(&mut p, n);
    }
    match role {
        Role::Network => {
            for n in network() {
                allow(&mut p, n);
            }
        }
        Role::Renderer => {
            // `fstat` through `fstatat(fd, "", AT_EMPTY_PATH)`, never a path lookup.
            allow_if_bits(&mut p, nr(libc::SYS_newfstatat), 3, AT_EMPTY_PATH, deny);
            allow_if_bits(&mut p, nr(libc::SYS_statx), 2, AT_EMPTY_PATH, deny);
        }
    }
    // Threads only: `clone` without CLONE_THREAD is a new process. Its denial is `EPERM` even
    // with `trap`: the C library makes this call with every signal blocked (`posix_spawn`,
    // `fork`), and a trap that cannot be delivered kills the process instead of failing the
    // call, so a refused spawn would end the process in diagnostics mode only. Not logged.
    allow_if_bits(
        &mut p,
        nr(libc::SYS_clone),
        0,
        CLONE_THREAD,
        RET_ERRNO | EPERM,
    );
    // `clone3` passes its flags in memory, which BPF cannot read: ENOSYS makes the C library
    // fall back to `clone`, whose flags the block above checks.
    errno(&mut p, nr(libc::SYS_clone3), ENOSYS);
    // Terminal queries and non-blocking mode only (no TIOCSTI and the like).
    allow_if_arg_in(
        &mut p,
        nr(libc::SYS_ioctl),
        1,
        &[TCGETS, FIONREAD, FIONBIO],
        deny,
    );
    // Thread names only.
    allow_if_arg_in(
        &mut p,
        nr(libc::SYS_prctl),
        0,
        &[PR_SET_NAME, PR_GET_NAME],
        deny,
    );
    // Resource limits of this process only.
    allow_if_arg_in(&mut p, nr(libc::SYS_prlimit64), 0, &[0], deny);
    // Signals to this process only (abort, thread wake-ups).
    allow_if_arg_in(&mut p, nr(libc::SYS_tgkill), 0, &[pid], deny);
    p.push(ret(deny));
    Ok(p)
}

/// Other architectures: no allowlist was written, so lockdown fails closed.
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
pub(crate) fn program_with(role: Role, pid: u32, trap: bool) -> io::Result<Vec<SockFilter>> {
    let _ = (role, pid, trap);
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "no seccomp allowlist for this architecture",
    ))
}

#[cfg(all(test, any(target_arch = "x86_64", target_arch = "aarch64")))]
mod tests {
    use super::*;

    /// A classic BPF interpreter for the instructions the builder emits.
    fn run(p: &[SockFilter], arch: u32, call: libc::c_long, args: [u64; 6]) -> u32 {
        let mut data = [0u8; 64];
        data[0..4].copy_from_slice(&(call as u32).to_le_bytes());
        data[4..8].copy_from_slice(&arch.to_le_bytes());
        for (i, a) in args.iter().enumerate() {
            let at = 16 + 8 * i;
            data[at..at + 8].copy_from_slice(&a.to_le_bytes());
        }
        let mut acc = 0u32;
        let mut pc = 0usize;
        loop {
            let ins = p[pc];
            pc += 1;
            match ins.code {
                LD_W_ABS => {
                    let at = ins.k as usize;
                    acc = u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
                }
                JEQ_K | JSET_K | 0x35 => {
                    let taken = match ins.code {
                        JEQ_K => acc == ins.k,
                        JSET_K => acc & ins.k != 0,
                        _ => acc >= ins.k,
                    };
                    pc += usize::from(if taken { ins.jt } else { ins.jf });
                }
                RET_K => return ins.k,
                other => panic!("unexpected opcode {other:#x}"),
            }
        }
    }

    fn check(role: Role, call: libc::c_long, args: [u64; 6]) -> u32 {
        let p = program(role, 4242).unwrap();
        assert!(p.len() < 4096);
        run(&p, AUDIT_ARCH, call, args)
    }

    const DENY: u32 = RET_ERRNO | EPERM;

    #[test]
    fn plain_calls_follow_the_lists() {
        for role in [Role::Renderer, Role::Network] {
            assert_eq!(check(role, libc::SYS_read, [0; 6]), RET_ALLOW);
            assert_eq!(check(role, libc::SYS_futex, [0; 6]), RET_ALLOW);
            assert_eq!(check(role, libc::SYS_exit_group, [0; 6]), RET_ALLOW);
            assert_eq!(check(role, libc::SYS_execve, [0; 6]), DENY);
            assert_eq!(check(role, libc::SYS_ptrace, [0; 6]), DENY);
            assert_eq!(check(role, libc::SYS_kill, [0; 6]), DENY);
        }
        assert_eq!(check(Role::Renderer, libc::SYS_openat, [0; 6]), DENY);
        assert_eq!(check(Role::Renderer, libc::SYS_socket, [0; 6]), DENY);
        assert_eq!(check(Role::Renderer, libc::SYS_connect, [0; 6]), DENY);
        assert_eq!(check(Role::Network, libc::SYS_openat, [0; 6]), RET_ALLOW);
        assert_eq!(check(Role::Network, libc::SYS_socket, [0; 6]), RET_ALLOW);
        assert_eq!(check(Role::Network, libc::SYS_connect, [0; 6]), RET_ALLOW);
    }

    #[test]
    fn argument_blocks_check_their_argument() {
        let r = Role::Renderer;
        let thread = u64::from(CLONE_THREAD | 0x0000_0f00);
        assert_eq!(
            check(r, libc::SYS_clone, [thread, 0, 0, 0, 0, 0]),
            RET_ALLOW
        );
        assert_eq!(check(r, libc::SYS_clone, [0x11, 0, 0, 0, 0, 0]), DENY);
        assert_eq!(check(r, libc::SYS_clone3, [0; 6]), RET_ERRNO | ENOSYS);
        for ok in [TCGETS, FIONREAD, FIONBIO] {
            assert_eq!(
                check(r, libc::SYS_ioctl, [1, u64::from(ok), 0, 0, 0, 0]),
                RET_ALLOW
            );
        }
        // TIOCSTI
        assert_eq!(check(r, libc::SYS_ioctl, [1, 0x5412, 0, 0, 0, 0]), DENY);
        assert_eq!(
            check(r, libc::SYS_prctl, [u64::from(PR_SET_NAME), 0, 0, 0, 0, 0]),
            RET_ALLOW
        );
        // PR_SET_DUMPABLE
        assert_eq!(check(r, libc::SYS_prctl, [4, 0, 0, 0, 0, 0]), DENY);
        assert_eq!(check(r, libc::SYS_prlimit64, [0; 6]), RET_ALLOW);
        assert_eq!(check(r, libc::SYS_prlimit64, [1, 0, 0, 0, 0, 0]), DENY);
        assert_eq!(check(r, libc::SYS_tgkill, [4242, 1, 6, 0, 0, 0]), RET_ALLOW);
        assert_eq!(check(r, libc::SYS_tgkill, [1, 1, 9, 0, 0, 0]), DENY);
        let empty = u64::from(AT_EMPTY_PATH);
        assert_eq!(
            check(r, libc::SYS_newfstatat, [3, 0, 0, empty, 0, 0]),
            RET_ALLOW
        );
        assert_eq!(check(r, libc::SYS_newfstatat, [3, 0, 0, 0, 0, 0]), DENY);
        assert_eq!(check(r, libc::SYS_statx, [3, 0, empty, 0, 0, 0]), RET_ALLOW);
        assert_eq!(check(r, libc::SYS_statx, [3, 0, 0, 0, 0, 0]), DENY);
        assert_eq!(
            check(Role::Network, libc::SYS_newfstatat, [3, 0, 0, 0, 0, 0]),
            RET_ALLOW
        );
    }

    #[test]
    fn the_trap_program_denies_the_same_calls_through_sigsys() {
        for role in [Role::Renderer, Role::Network] {
            let plain = program(role, 4242).unwrap();
            let trap = program_with(role, 4242, true).unwrap();
            assert_eq!(plain.len(), trap.len());
            let mut trapped = 0;
            for (a, b) in plain.iter().zip(&trap) {
                if *a == ret(RET_ERRNO | EPERM) && *b == ret(RET_TRAP) {
                    trapped += 1;
                } else {
                    assert_eq!(a, b);
                }
            }
            // Every denial but the one of `clone` (see `program_with`).
            let denials = plain
                .iter()
                .filter(|s| **s == ret(RET_ERRNO | EPERM))
                .count();
            assert_eq!(trapped, denials - 1);
            let run_trap = |call: libc::c_long, args: [u64; 6]| run(&trap, AUDIT_ARCH, call, args);
            assert_eq!(run_trap(libc::SYS_read, [0; 6]), RET_ALLOW);
            assert_eq!(run_trap(libc::SYS_execve, [0; 6]), RET_TRAP);
            assert_eq!(run_trap(libc::SYS_clone3, [0; 6]), RET_ERRNO | ENOSYS);
            assert_eq!(
                run_trap(libc::SYS_clone, [0x11, 0, 0, 0, 0, 0]),
                RET_ERRNO | EPERM
            );
        }
    }

    #[test]
    fn other_architectures_are_killed() {
        let p = program(Role::Renderer, 1).unwrap();
        assert_eq!(
            run(&p, 0x4000_0003, libc::SYS_read, [0; 6]),
            RET_KILL_PROCESS
        );
        #[cfg(target_arch = "x86_64")]
        assert_eq!(
            run(&p, AUDIT_ARCH, 0x4000_0000 | libc::SYS_read, [0; 6]),
            RET_KILL_PROCESS
        );
    }

    #[test]
    fn every_jump_stays_inside_the_program() {
        for role in [Role::Renderer, Role::Network] {
            let p = program(role, 1).unwrap();
            for (i, ins) in p.iter().enumerate() {
                if ins.code != LD_W_ABS && ins.code != RET_K {
                    assert!(i + 1 + usize::from(ins.jt.max(ins.jf)) < p.len(), "{i}");
                }
            }
            assert_eq!(p.last().map(|i| i.code), Some(RET_K));
        }
    }
}
