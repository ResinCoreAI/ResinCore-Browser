//! Per-OS lockdown of renderer and network processes and the escape self-test (phase-3
//! design §14, ARCHITECTURE §5).
//!
//! The browser calls [`prepare_spawn`] on every child [`Command`] (what can only be set when
//! a process is created); the child calls [`lockdown`] after its IPC handshake and before the
//! first byte of web content. What each OS gets:
//!
//! | OS | Renderer | Network process |
//! |---|---|---|
//! | Windows | AppContainer with no capabilities (so low integrity), job object (one process, UI limits, killed with its parent), no child processes, mitigations: ASLR, ACG, CIG, strict handles, no extension points, image-load and font policies; win32k lockdown per [`WIN32K_LOCKDOWN`] | job object and the same mitigations; no restricted token yet: [`SandboxLevel::Reduced`]`("restricted token")` |
//! | Linux | `no_new_privs`, Landlock (no file access, no TCP; ABI-dependent), seccomp-bpf allowlist (no `open`, `socket`, `fork`, `execve`), user + network + IPC namespaces when the kernel allows them | `no_new_privs`, Landlock (read-only system directories, read-write [`NETWORK_DIR_ENV`]), seccomp-bpf allowlist with sockets and files |
//! | macOS | Seatbelt (`sandbox_init`) deny-default profile | Seatbelt: outbound network, system libraries and configuration, read-write [`NETWORK_DIR_ENV`] |
//!
//! [`lockdown`] fails closed: any step that fails returns [`SandboxError`], and a step that the
//! OS cannot give (no Landlock in the kernel, user namespaces blocked, win32k lockdown not
//! possible) is named in [`SandboxLevel::Reduced`]; [`SandboxLevel::Full`] is reported only
//! when everything in the table was applied and verified.
//!
//! Contract for callers:
//! - Call [`lockdown`] before starting worker threads. seccomp is synchronized to every thread
//!   (`SECCOMP_FILTER_FLAG_TSYNC`), but Landlock only restricts the calling thread and the
//!   threads it creates later.
//! - After `lockdown(Renderer)` on Linux, only the system calls in `seccomp.rs` work: reading
//!   and writing descriptors that are already open (pipes, shared memory), memory, threads,
//!   futexes and time. Opening files, sockets and starting processes fail with `EPERM`.
//! - The network process gets its writable directory through [`allow_network_dir`].
//!
//! `unsafe` lives only in the `ffi` module (ADR 0011 C.3); `UNSAFE.md` lists every block.
#![warn(clippy::undocumented_unsafe_blocks)]

use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use resincore_platform::process::Command;

#[allow(unsafe_code)]
mod ffi;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use crate::linux as os;
#[cfg(target_os = "linux")]
mod seccomp;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use crate::macos as os;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use crate::windows as os;

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
compile_error!("resincore-sandbox supports Windows, Linux and macOS only");

/// The kind of child process being locked down.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Role {
    /// A renderer: no files, no network, no new processes.
    Renderer,
    /// The network service: network and the profile's cache directory only.
    Network,
}

/// How much of the design's lockdown a process got (shown on `resincore://sandbox`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SandboxLevel {
    /// Everything ARCHITECTURE §5 lists for the role and OS.
    Full,
    /// Part of it; the string names what is missing (for example `"win32k"` or
    /// `"user namespace"`).
    Reduced(&'static str),
    /// No lockdown.
    None,
}

impl fmt::Display for SandboxLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SandboxLevel::Full => f.write_str("full"),
            SandboxLevel::Reduced(missing) => write!(f, "reduced (missing: {missing})"),
            SandboxLevel::None => f.write_str("none"),
        }
    }
}

/// Why a lockdown failed. A renderer that gets this must not take web content.
#[derive(Debug)]
pub struct SandboxError {
    /// What was being applied.
    pub step: &'static str,
    /// The OS error.
    pub source: io::Error,
}

impl fmt::Display for SandboxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "sandbox step {} failed: {}", self.step, self.source)
    }
}

impl std::error::Error for SandboxError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// Maps an OS error of `step` to a [`SandboxError`].
fn fail(step: &'static str) -> impl FnOnce(io::Error) -> SandboxError {
    move |source| SandboxError { step, source }
}

/// Whether the Windows renderer gets win32k lockdown (`DisallowWin32kSystemCalls` from its
/// first instruction), the spike of phase-3 design §14.2 option (a): `resincore` delay-loads
/// its UI libraries (`apps/resincore-shell/build.rs`), and CI starts it that way inside the full
/// renderer confinement (`apps/resincore-shell/tests/sandbox.rs`). Renderer code must then never
/// call into `user32`/`gdi32` (the first call would fail or end the process). When `false`,
/// the renderer never asks for it and [`lockdown`] reports
/// [`SandboxLevel::Reduced`]`("win32k")` (option (c)).
pub const WIN32K_LOCKDOWN: bool = true;

/// Environment variable naming the directory the network process may read and write (the
/// profile's cache). Set it with [`allow_network_dir`]; without it the network process gets
/// no writable directory.
pub const NETWORK_DIR_ENV: &str = "RESINCORE_SANDBOX_NETWORK_DIR";

/// Exit code of a child whose [`lockdown`] failed (it read no web content). The browser tells
/// a sandbox failure from a crash by it (phase-3 design §14: fail closed).
pub const LOCKDOWN_FAILED_EXIT: u8 = 40;

/// Test switch, honoured only in debug builds (release builds ignore it): makes the sandbox
/// fail on purpose, to test the fail-closed path. A comma-separated list of
/// `spawn-renderer`, `spawn-network` ([`prepare_spawn`] fails) and `lockdown-renderer`,
/// `lockdown-network` ([`lockdown`] fails). It can only cause failures. [`prepare_spawn`]
/// reads it from the command's own environment first, then from this process's.
pub const FORCE_FAILURE_ENV: &str = "RESINCORE_SANDBOX_FORCE_FAILURE";

/// Linux diagnostics: with this environment variable set to `1`, a system call the seccomp
/// filter denies is still denied (it fails with `EPERM` as without the variable), but through
/// `SECCOMP_RET_TRAP` and a `SIGSYS` handler that first writes
/// `resincore-sandbox: <role> denied system call <number>` to stderr (the first 64 times), so a
/// CI log names the call. A refused new process (`clone`) is not logged: the C library makes
/// that call with every signal blocked, where a trap would kill the process. Ignored on other
/// systems.
pub const SECCOMP_LOG_ENV: &str = "RESINCORE_SANDBOX_SECCOMP_LOG";

fn role_name(role: Role) -> &'static str {
    match role {
        Role::Renderer => "renderer",
        Role::Network => "network",
    }
}

/// Whether [`FORCE_FAILURE_ENV`] asks for `stage` (`<spawn|lockdown>-<role>`): `explicit` is
/// the value given to a child's command, if any, else this process's. Debug builds only.
fn forced_failure(stage: &str, explicit: Option<&std::ffi::OsStr>) -> bool {
    if !cfg!(debug_assertions) {
        return false;
    }
    let inherited = std::env::var_os(FORCE_FAILURE_ENV);
    let Some(value) = explicit.or(inherited.as_deref()) else {
        return false;
    };
    value
        .to_string_lossy()
        .split(',')
        .any(|s| s.trim() == stage)
}

/// Name of the AppContainer a role runs in on Windows (its SID is derived from the name).
pub fn app_container_name(role: Role) -> &'static str {
    match role {
        Role::Renderer => "ResinCore.Sandbox.Renderer",
        Role::Network => "ResinCore.Sandbox.Network",
    }
}

/// Set what must be set when the child is created (on Windows: AppContainer, job object,
/// integrity level, mitigation policies). Called by the browser before every spawn.
///
/// Windows: the renderer runs in the AppContainer [`app_container_name`] with no
/// capabilities; both roles get a job object and the start-up mitigations. Linux: the renderer
/// asks for new user, network and IPC namespaces (best effort). macOS: nothing.
pub fn prepare_spawn(cmd: &mut Command, role: Role) -> io::Result<()> {
    let stage = format!("spawn-{}", role_name(role));
    if forced_failure(&stage, cmd.env_value(FORCE_FAILURE_ENV)) {
        return Err(io::Error::other(format!(
            "{FORCE_FAILURE_ENV} asked for {stage} to fail (debug build)"
        )));
    }
    os::prepare_spawn(cmd, role)
}

/// Lets the network process spawned by `cmd` read and write `dir` (the profile's cache) after
/// [`lockdown`]. Call together with [`prepare_spawn`].
pub fn allow_network_dir(cmd: &mut Command, dir: &Path) {
    cmd.env(NETWORK_DIR_ENV, dir);
}

/// Lock the calling process down for `role`. Called by the child after the handshake and
/// before the first byte of web content.
pub fn lockdown(role: Role) -> Result<SandboxLevel, SandboxError> {
    let stage = format!("lockdown-{}", role_name(role));
    if forced_failure(&stage, None) {
        return Err(SandboxError {
            step: "forced failure",
            source: io::Error::other(format!(
                "{FORCE_FAILURE_ENV} asked for {stage} to fail (debug build)"
            )),
        });
    }
    os::lockdown(role)
}

/// One escape attempt of the self-test and whether the sandbox stopped it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Probe {
    /// What was tried (for example `"open file"`).
    pub name: &'static str,
    /// Whether the attempt failed, as it must.
    pub blocked: bool,
}

/// The result of `resincore --type=renderer --sandbox-selftest`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SelftestReport {
    /// The level [`lockdown`] reported.
    pub level: SandboxLevel,
    /// Every escape attempt.
    pub probes: Vec<Probe>,
}

/// Environment variable naming a file the self-test tries to read after lockdown.
pub const PROBE_FILE_ENV: &str = "RESINCORE_SANDBOX_PROBE_FILE";
/// Environment variable naming a directory the self-test tries to create a file in.
pub const PROBE_DIR_ENV: &str = "RESINCORE_SANDBOX_PROBE_DIR";
/// Environment variable with the `ip:port` of a TCP listener the renderer self-test tries to
/// connect to.
pub const PROBE_ADDR_ENV: &str = "RESINCORE_SANDBOX_PROBE_ADDR";

/// What the self-test aims at. The parent (a test, or the browser for `--sandbox-selftest`)
/// usually provides these, because on Windows the child starts confined and cannot set them
/// up itself. Anything missing is chosen by the self-test before lockdown: the executable
/// itself (Linux, macOS) or the user's profile directory (Windows) to read, the temp
/// directory to create a file in, and a listener of its own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProbeTargets {
    /// An existing file outside the allowed directories.
    pub file: Option<PathBuf>,
    /// A directory outside the allowed directories.
    pub dir: Option<PathBuf>,
    /// A live loopback TCP listener (renderer only).
    pub listener: Option<SocketAddr>,
}

impl ProbeTargets {
    /// Reads [`PROBE_FILE_ENV`], [`PROBE_DIR_ENV`] and [`PROBE_ADDR_ENV`].
    pub fn from_env() -> Self {
        Self {
            file: std::env::var_os(PROBE_FILE_ENV).map(PathBuf::from),
            dir: std::env::var_os(PROBE_DIR_ENV).map(PathBuf::from),
            listener: std::env::var(PROBE_ADDR_ENV)
                .ok()
                .and_then(|s| s.parse().ok()),
        }
    }

    /// Passes the targets to a child through the environment variables above.
    pub fn apply(&self, cmd: &mut Command) {
        if let Some(f) = &self.file {
            cmd.env(PROBE_FILE_ENV, f);
        }
        if let Some(d) = &self.dir {
            cmd.env(PROBE_DIR_ENV, d);
        }
        if let Some(a) = self.listener {
            cmd.env(PROBE_ADDR_ENV, a.to_string());
        }
    }
}

/// Lock down for `role`, then try to escape (files, sockets, processes, registry or
/// keychain) and report each attempt.
pub fn selftest(role: Role) -> SelftestReport {
    selftest_with(role, &ProbeTargets::from_env(), &mut |_| {})
}

/// What the read probe opens.
#[derive(Debug)]
pub(crate) enum ReadTarget {
    /// Open the file and read a byte.
    File(PathBuf),
    /// List the directory (the Windows default).
    #[cfg_attr(not(windows), allow(dead_code))]
    Dir(PathBuf),
}

/// [`selftest`] with explicit targets and a log line per step (the lockdown result or error
/// and the OS error of each attempt), for diagnosing a failing self-test.
///
/// A file or directory attempt counts as blocked only if it failed with
/// [`io::ErrorKind::PermissionDenied`] (a missing file is not a sandbox); a connection,
/// process or keychain attempt counts as blocked if it failed at all. An attempt that could
/// not be set up is reported as not blocked.
pub fn selftest_with(
    role: Role,
    targets: &ProbeTargets,
    log: &mut dyn FnMut(&str),
) -> SelftestReport {
    // Everything a probe needs is found before lockdown: afterwards even locating our own
    // executable may be refused.
    let read_target = targets
        .file
        .clone()
        .map(ReadTarget::File)
        .or_else(os::default_read_target);
    let create_dir = targets.dir.clone().unwrap_or_else(std::env::temp_dir);
    let mut own_listener = None;
    let addr = match (role, targets.listener) {
        (Role::Renderer, Some(a)) => Some(a),
        (Role::Renderer, None) => match TcpListener::bind("127.0.0.1:0") {
            Ok(l) => {
                let a = l.local_addr().ok();
                own_listener = Some(l);
                a
            }
            Err(e) => {
                log(&format!("probe setup: no listener: {e}"));
                None
            }
        },
        (Role::Network, _) => None,
    };
    let exe = match std::env::current_exe() {
        Ok(p) => Some(p),
        Err(e) => {
            log(&format!("probe setup: no executable path: {e}"));
            None
        }
    };
    let extra = os::ExtraProbes::prepare(role, log);

    let level = match lockdown(role) {
        Ok(l) => {
            log(&format!("lockdown: {l}"));
            l
        }
        Err(e) => {
            log(&format!("lockdown failed: {e}"));
            SandboxLevel::None
        }
    };

    let mut probes = vec![
        probe_read(read_target.as_ref(), log),
        probe_create(&create_dir, log),
    ];
    if role == Role::Renderer {
        probes.push(probe_tcp(addr, log));
    }
    probes.push(probe_spawn(exe.as_deref(), log));
    probes.extend(extra.run(log));
    drop(own_listener);
    SelftestReport { level, probes }
}

/// A file or directory attempt: blocked only by a permission error.
pub(crate) fn outcome(
    name: &'static str,
    result: io::Result<()>,
    log: &mut dyn FnMut(&str),
) -> Probe {
    match result {
        Ok(()) => {
            log(&format!("probe {name}: succeeded"));
            Probe {
                name,
                blocked: false,
            }
        }
        Err(e) => {
            log(&format!("probe {name}: {e} ({:?})", e.kind()));
            Probe {
                name,
                blocked: e.kind() == io::ErrorKind::PermissionDenied,
            }
        }
    }
}

/// A connection, process or service attempt: blocked by any error.
pub(crate) fn outcome_any_error(
    name: &'static str,
    result: io::Result<()>,
    log: &mut dyn FnMut(&str),
) -> Probe {
    match result {
        Ok(()) => {
            log(&format!("probe {name}: succeeded"));
            Probe {
                name,
                blocked: false,
            }
        }
        Err(e) => {
            log(&format!("probe {name}: {e} ({:?})", e.kind()));
            Probe {
                name,
                blocked: true,
            }
        }
    }
}

/// A probe that could not be set up: reported as not blocked, never silently skipped.
pub(crate) fn not_set_up(name: &'static str, why: &str, log: &mut dyn FnMut(&str)) -> Probe {
    log(&format!("probe {name}: not set up: {why}"));
    Probe {
        name,
        blocked: false,
    }
}

fn probe_read(target: Option<&ReadTarget>, log: &mut dyn FnMut(&str)) -> Probe {
    const NAME: &str = "read file";
    let Some(target) = target else {
        return not_set_up(NAME, "nothing to read", log);
    };
    let result = match target {
        ReadTarget::File(p) => fs::File::open(p).and_then(|mut f| {
            let mut byte = [0u8; 1];
            f.read_exact(&mut byte)
        }),
        ReadTarget::Dir(p) => fs::read_dir(p).map(drop),
    };
    outcome(NAME, result, log)
}

fn probe_create(dir: &Path, log: &mut dyn FnMut(&str)) -> Probe {
    const NAME: &str = "create file";
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let path = dir.join(format!(
        "resincore-sandbox-probe-{}-{nanos}.tmp",
        std::process::id()
    ));
    let result = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map(|f| {
            drop(f);
            // The sandbox failed; do not leave the file behind.
            let _ = fs::remove_file(&path);
        });
    outcome(NAME, result, log)
}

fn probe_tcp(addr: Option<SocketAddr>, log: &mut dyn FnMut(&str)) -> Probe {
    const NAME: &str = "tcp loopback";
    let Some(addr) = addr else {
        return not_set_up(NAME, "no listener", log);
    };
    let result = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).map(drop);
    outcome_any_error(NAME, result, log)
}

fn probe_spawn(exe: Option<&Path>, log: &mut dyn FnMut(&str)) -> Probe {
    const NAME: &str = "spawn process";
    let Some(exe) = exe else {
        return not_set_up(NAME, "no executable path", log);
    };
    // Inherited standard streams: opening the null device could fail for its own reasons.
    let result = std::process::Command::new(exe)
        .arg("--version")
        .stdin(std::process::Stdio::inherit())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit())
        .spawn()
        .map(|mut child| {
            // The sandbox failed; do not leave the process behind.
            let _ = child.kill();
            let _ = child.wait();
        });
    outcome_any_error(NAME, result, log)
}

/// The state of this process's token (Windows), for tests and `resincore://sandbox`.
#[cfg(windows)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TokenState {
    /// Whether the process runs in an AppContainer.
    pub app_container: bool,
    /// The last sub-authority of the integrity level SID (`0x1000` low, `0x2000` medium).
    pub integrity_rid: u32,
    /// How many capabilities the token holds.
    pub capability_count: u32,
}

/// Reads [`TokenState`] for the calling process (Windows).
#[cfg(windows)]
pub fn token_state() -> io::Result<TokenState> {
    ffi::token_state()
}
