//! Spawning a child process that inherits only the handles it is given (phase-3 design §12.5,
//! §13).
//!
//! [`Command`] collects the executable, arguments, extra environment variables and the handles
//! to pass. Each `pass_*` call returns a token string for the child's command line or
//! environment; the child turns it back into a handle with [`OsHandle::from_arg`],
//! [`OsPipe::from_arg`] or [`SharedMemory::from_arg`]. Nothing else is inherited:
//!
//! - Windows: `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` names exactly the passed handles (plus the
//!   standard handles with [`Stdio::Inherit`]); they are inheritable only during
//!   `CreateProcessW`.
//! - Linux/macOS: the passed descriptors become 3, 4, … in the child and every other
//!   descriptor above 2 is marked close-on-exec between fork and exec.
//!
//! The sandbox adds its spawn attributes on top of this through [`Command::sandbox`]
//! (`resincore_sandbox::prepare_spawn` fills in a [`SpawnSandbox`]; design §14).

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;
#[cfg(unix)]
use std::time::Instant;

use crate::ffi;
use crate::handle::OsHandle;
use crate::pipe::OsPipe;
use crate::shm::SharedMemory;
use crate::token::invalid;

/// Most handles one [`Command`] may pass (a pipe end counts as two on Windows).
pub const MAX_PASSED_HANDLES: usize = 16;
/// Most arguments one [`Command`] may carry.
const MAX_ARGS: usize = 256;
/// Most extra environment variables one [`Command`] may carry.
const MAX_ENV: usize = 64;
/// Exit code a child killed with [`ChildProcess::kill`] reports on Windows.
pub const KILLED_EXIT_CODE: i32 = 1;

/// What the child gets as stdin, stdout and stderr.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Stdio {
    /// Nothing (the null device on Unix, no handles and no console window on Windows).
    #[default]
    Null,
    /// The parent's own standard streams.
    Inherit,
}

/// Confinement the operating system applies when the child is created (phase-3 design §14).
/// Everything is off by default; `resincore_sandbox::prepare_spawn` decides what to switch on.
/// Fields that do not apply to the running OS are ignored.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpawnSandbox {
    /// Windows: start the child in the AppContainer with this name (its profile is registered
    /// for the current user on first use) with no capabilities, so it runs at low integrity.
    /// The spawn first makes sure that AppContainer may read and execute the executable and
    /// its directory (adding a non-inherited allow entry to their DACLs if needed) and starts
    /// the child in that directory.
    pub app_container: Option<String>,
    /// Windows: start the child in a new job object that allows one active process (so the
    /// child cannot start another), has every UI limit, suppresses error dialogs and kills the
    /// child when the [`ChildProcess`] is dropped; the child is also barred from creating
    /// processes by `PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY` and gets no console.
    pub job: bool,
    /// Windows: mitigation policies that are safe from the child's first instruction (ASLR
    /// forced, bottom-up and high-entropy; heap termination; no extension points; no
    /// non-system fonts; no remote or low-label images; system32 images first).
    pub mitigations: bool,
    /// Windows: no win32k system calls from the first instruction. A binary that loads
    /// `user32.dll` at startup cannot start this way (phase-3 design §14.2).
    pub win32k_lockdown: bool,
    /// Linux: after the fork, enter new user, network and IPC namespaces (mapping only the
    /// current user and group) if a probe child, forked once per process, could. If the kernel
    /// refuses (for example Ubuntu's AppArmor restriction, which lets `unshare` succeed but
    /// refuses the id maps), the child starts without them; `resincore_sandbox::lockdown` reports
    /// that.
    pub namespaces: bool,
}

/// A process to spawn. See the module docs.
#[derive(Debug)]
pub struct Command {
    exe: PathBuf,
    args: Vec<OsString>,
    env: Vec<(OsString, OsString)>,
    handles: Vec<OsHandle>,
    stdio: Stdio,
    sandbox: SpawnSandbox,
}

impl Command {
    /// A command running `exe` (an absolute path: no search path lookup is done).
    pub fn new(exe: impl AsRef<Path>) -> Self {
        Self {
            exe: exe.as_ref().to_path_buf(),
            args: Vec::new(),
            env: Vec::new(),
            handles: Vec::new(),
            stdio: Stdio::Null,
            sandbox: SpawnSandbox::default(),
        }
    }

    /// Sets the confinement applied when the child is created (replacing any earlier one).
    pub fn sandbox(&mut self, sandbox: SpawnSandbox) -> &mut Self {
        self.sandbox = sandbox;
        self
    }

    /// The confinement set with [`sandbox`](Self::sandbox).
    pub fn sandbox_settings(&self) -> &SpawnSandbox {
        &self.sandbox
    }

    /// Appends one argument. Arguments beyond the limit make [`ChildProcess::spawn`] fail.
    pub fn arg(&mut self, arg: impl AsRef<OsStr>) -> &mut Self {
        self.args.push(arg.as_ref().to_os_string());
        self
    }

    /// Sets an environment variable for the child on top of the inherited environment.
    pub fn env(&mut self, key: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> &mut Self {
        self.env
            .push((key.as_ref().to_os_string(), value.as_ref().to_os_string()));
        self
    }

    /// The value set for `key` with [`env`](Self::env) (the last one), if any; inherited
    /// variables are not looked at.
    pub fn env_value(&self, key: impl AsRef<OsStr>) -> Option<&OsStr> {
        let key = key.as_ref();
        self.env
            .iter()
            .rev()
            .find(|(k, _)| k.as_os_str() == key)
            .map(|(_, v)| v.as_os_str())
    }

    /// Chooses the child's standard streams (default [`Stdio::Null`]).
    pub fn stdio(&mut self, stdio: Stdio) -> &mut Self {
        self.stdio = stdio;
        self
    }

    /// Value the `index`-th passed handle will have in the child.
    fn child_value(&self, handle: &OsHandle) -> u64 {
        #[cfg(windows)]
        {
            // Inherited handles keep their value.
            handle.raw_value()
        }
        #[cfg(unix)]
        {
            let _ = handle;
            // Descriptors are renumbered 3, 4, … in pass order.
            3 + self.handles.len() as u64
        }
    }

    fn push(&mut self, handle: OsHandle) -> io::Result<u64> {
        if self.handles.len() >= MAX_PASSED_HANDLES {
            return Err(invalid("too many handles for one child"));
        }
        let value = self.child_value(&handle);
        self.handles.push(handle);
        Ok(value)
    }

    /// Passes a handle (taking ownership; it is closed in this process after the spawn).
    /// Returns the token for [`OsHandle::from_arg`] in the child.
    pub fn pass_handle(&mut self, handle: OsHandle) -> io::Result<String> {
        self.push(handle).map(|v| v.to_string())
    }

    /// Passes a pipe end (taking ownership, so this process keeps no copy and sees end of
    /// stream when the child exits). Returns the token for [`OsPipe::from_arg`] in the child.
    pub fn pass_pipe(&mut self, pipe: OsPipe) -> io::Result<String> {
        let handles = pipe.into_handles();
        if self.handles.len() + handles.len() > MAX_PASSED_HANDLES {
            return Err(invalid("too many handles for one child"));
        }
        let mut values = Vec::with_capacity(handles.len());
        for h in handles {
            values.push(self.push(h)?.to_string());
        }
        Ok(values.join("."))
    }

    /// Passes a duplicate of a shared-memory handle with the same rights (the caller keeps
    /// `shm`; pass the result of [`SharedMemory::seal_read_only`] for a read-only peer).
    /// Returns the token for [`SharedMemory::from_arg`] in the child.
    pub fn pass_shm(&mut self, shm: &SharedMemory) -> io::Result<String> {
        let value = self.push(shm.handle().try_clone()?)?;
        Ok(format!("{value}{}", shm.token_suffix()))
    }

    fn check_limits(&self) -> io::Result<()> {
        if self.args.len() > MAX_ARGS {
            return Err(invalid("too many arguments"));
        }
        if self.env.len() > MAX_ENV {
            return Err(invalid("too many environment variables"));
        }
        for (k, v) in &self.env {
            let k = k.to_string_lossy();
            let bad_key = k.is_empty() || k.contains('=') || k.contains('\0');
            if bad_key || v.to_string_lossy().contains('\0') {
                return Err(invalid("bad environment variable"));
            }
        }
        Ok(())
    }
}

/// How a child process ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ExitStatus {
    /// It exited with this code (on Windows, also the code given to `TerminateProcess`).
    Code(i32),
    /// Unix: it was ended by this signal.
    Signal(i32),
}

impl ExitStatus {
    /// Whether it exited with code 0.
    pub fn success(self) -> bool {
        self == ExitStatus::Code(0)
    }
}

/// A running (or finished) child process. Dropping it kills the child if it is still running
/// and reaps it, so a browser never leaves an orphaned renderer behind.
#[derive(Debug)]
pub struct ChildProcess {
    inner: Inner,
    status: Option<ExitStatus>,
}

#[cfg(windows)]
#[derive(Debug)]
struct Inner {
    process: crate::handle::Owned,
    pid: u32,
    /// The child's job ([`SpawnSandbox::job`]); closing it kills the child.
    _job: Option<crate::handle::Owned>,
}

#[cfg(unix)]
#[derive(Debug)]
struct Inner {
    child: std::process::Child,
}

impl ChildProcess {
    /// Starts `cmd`. The passed handles are closed in this process afterwards, whether or not
    /// the spawn succeeded.
    pub fn spawn(cmd: Command) -> io::Result<Self> {
        cmd.check_limits()?;
        let inner = spawn_inner(&cmd)?;
        drop(cmd);
        Ok(Self {
            inner,
            status: None,
        })
    }

    /// The OS process id.
    pub fn id(&self) -> u32 {
        #[cfg(windows)]
        {
            self.inner.pid
        }
        #[cfg(unix)]
        {
            self.inner.child.id()
        }
    }

    /// The exit status if the child has ended, without blocking.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.wait_for(Some(Duration::ZERO))
    }

    /// Blocks until the child ends.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        self.wait_for(None)?
            .ok_or_else(|| io::Error::other("wait returned without a status"))
    }

    /// Blocks up to `timeout` for the child to end; `Ok(None)` if it is still running.
    pub fn wait_timeout(&mut self, timeout: Duration) -> io::Result<Option<ExitStatus>> {
        self.wait_for(Some(timeout))
    }

    fn wait_for(&mut self, timeout: Option<Duration>) -> io::Result<Option<ExitStatus>> {
        if let Some(s) = self.status {
            return Ok(Some(s));
        }
        let status = wait_inner(&mut self.inner, timeout)?;
        self.status = status;
        Ok(status)
    }

    /// Private memory of the child in bytes ([`crate::memory`]); an error once it has been
    /// reaped (its pid may belong to another process by then).
    pub fn private_bytes(&self) -> io::Result<u64> {
        if self.status.is_some() {
            return Err(io::Error::other("the process has ended"));
        }
        #[cfg(windows)]
        {
            ffi::process_private_bytes(&self.inner.process)
        }
        #[cfg(unix)]
        {
            crate::memory::pid_private_bytes(self.id())
        }
    }

    /// Kills the child (Windows: `TerminateProcess` with [`KILLED_EXIT_CODE`]; Unix:
    /// `SIGKILL`). Does nothing if it has already been reaped. Call [`wait`](Self::wait)
    /// afterwards for the status.
    pub fn kill(&mut self) -> io::Result<()> {
        if self.status.is_some() {
            return Ok(());
        }
        #[cfg(windows)]
        {
            match ffi::process_kill(&self.inner.process, KILLED_EXIT_CODE as u32) {
                Ok(()) => Ok(()),
                // Already exited on its own: not an error.
                Err(_) if ffi::process_wait(&self.inner.process, Some(Duration::ZERO))? => Ok(()),
                Err(e) => Err(e),
            }
        }
        #[cfg(unix)]
        {
            // std never signals a child it has already reaped.
            self.inner.child.kill()
        }
    }
}

impl Drop for ChildProcess {
    fn drop(&mut self) {
        if self.status.is_none() {
            let _ = self.kill();
            let _ = self.wait_timeout(Duration::from_secs(5));
        }
    }
}

#[cfg(windows)]
fn spawn_inner(cmd: &Command) -> io::Result<Inner> {
    let app = ffi::wide_nul(cmd.exe.as_os_str())?;
    let mut line = command_line(&cmd.exe, &cmd.args)?;
    let env = if cmd.env.is_empty() {
        None
    } else {
        Some(environment_block(std::env::vars_os(), &cmd.env)?)
    };
    let pass: Vec<&crate::handle::Owned> = cmd.handles.iter().map(|h| &h.0).collect();
    let stdio = match cmd.stdio {
        Stdio::Null => ffi::ChildStdio::Null,
        Stdio::Inherit => ffi::ChildStdio::Inherit,
    };
    let sb = &cmd.sandbox;
    let sid = match &sb.app_container {
        Some(name) => Some(ffi::AppContainerSid::derive(name)?),
        None => None,
    };
    let mut cwd = None;
    if let Some(sid) = &sid {
        let dir = cmd
            .exe
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .ok_or_else(|| invalid("executable path has no directory"))?;
        ffi::grant_app_container(sid, &cmd.exe)?;
        ffi::grant_app_container(sid, dir)?;
        cwd = Some(ffi::wide_nul(dir.as_os_str())?);
    }
    let job = if sb.job {
        Some(ffi::job_create()?)
    } else {
        None
    };
    let mut mitigation = 0;
    if sb.mitigations {
        mitigation |= ffi::SPAWN_MITIGATIONS;
    }
    if sb.win32k_lockdown {
        mitigation |= ffi::MITIGATION_WIN32K_DISABLE;
    }
    let conf = ffi::Confinement {
        app_container: sid.as_ref(),
        job: job.as_ref(),
        mitigation,
        no_child_process: sb.job,
        current_dir: cwd.as_deref(),
    };
    let p = ffi::spawn(&app, &mut line, env.as_deref(), &pass, stdio, &conf)?;
    Ok(Inner {
        process: p.process,
        pid: p.pid,
        _job: job,
    })
}

#[cfg(unix)]
fn spawn_inner(cmd: &Command) -> io::Result<Inner> {
    let pass: Vec<&crate::handle::Owned> = cmd.handles.iter().map(|h| &h.0).collect();
    let child = ffi::spawn(
        &cmd.exe,
        &cmd.args,
        &cmd.env,
        &pass,
        cmd.stdio == Stdio::Inherit,
        cmd.sandbox.namespaces,
    )?;
    Ok(Inner { child })
}

#[cfg(windows)]
fn wait_inner(inner: &mut Inner, timeout: Option<Duration>) -> io::Result<Option<ExitStatus>> {
    if !ffi::process_wait(&inner.process, timeout)? {
        return Ok(None);
    }
    let code = ffi::process_exit_code(&inner.process)?;
    Ok(Some(ExitStatus::Code(code as i32)))
}

#[cfg(unix)]
fn wait_inner(inner: &mut Inner, timeout: Option<Duration>) -> io::Result<Option<ExitStatus>> {
    use std::os::unix::process::ExitStatusExt;
    let convert = |s: std::process::ExitStatus| match (s.code(), s.signal()) {
        (Some(c), _) => ExitStatus::Code(c),
        (None, Some(sig)) => ExitStatus::Signal(sig),
        (None, None) => ExitStatus::Code(-1),
    };
    let Some(timeout) = timeout else {
        return inner.child.wait().map(|s| Some(convert(s)));
    };
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(s) = inner.child.try_wait()? {
            return Ok(Some(convert(s)));
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(None);
        }
        std::thread::sleep((deadline - now).min(Duration::from_millis(5)));
    }
}

/// Builds a Windows command line (NUL-terminated UTF-16) that `CommandLineToArgvW` and the C
/// runtime split back into `exe` followed by `args` unchanged.
#[cfg(any(windows, test))]
fn command_line(exe: &Path, args: &[OsString]) -> io::Result<Vec<u16>> {
    /// `CreateProcessW` limit, in UTF-16 units including the terminator.
    const MAX_COMMAND_LINE: usize = 32_767;
    let exe: Vec<u16> = exe.as_os_str().to_string_lossy().encode_utf16().collect();
    // The program name is parsed without escapes: it is quoted as is, so it may not contain a
    // quote (Windows paths cannot).
    if exe.contains(&u16::from(b'"')) || exe.contains(&0) {
        return Err(invalid("bad executable path"));
    }
    let mut out = Vec::with_capacity(exe.len() + 3);
    out.push(u16::from(b'"'));
    out.extend_from_slice(&exe);
    out.push(u16::from(b'"'));
    for arg in args {
        let arg: Vec<u16> = arg.to_string_lossy().encode_utf16().collect();
        if arg.contains(&0) {
            return Err(invalid("argument contains NUL"));
        }
        out.push(u16::from(b' '));
        append_quoted(&mut out, &arg);
        if out.len() >= MAX_COMMAND_LINE {
            return Err(invalid("command line too long"));
        }
    }
    out.push(0);
    Ok(out)
}

/// Appends one argument using the rules `CommandLineToArgvW` undoes: quote when needed;
/// inside quotes, backslashes are literal unless they precede a quote, where they are doubled
/// and the quote is escaped.
#[cfg(any(windows, test))]
fn append_quoted(out: &mut Vec<u16>, arg: &[u16]) {
    let special = |c: u16| matches!(c, 0x20 | 0x09 | 0x0A | 0x0B | 0x22);
    if !arg.is_empty() && !arg.iter().copied().any(special) {
        out.extend_from_slice(arg);
        return;
    }
    let backslash = u16::from(b'\\');
    out.push(u16::from(b'"'));
    let mut run = 0usize;
    for &c in arg {
        if c == backslash {
            run += 1;
        } else {
            if c == u16::from(b'"') {
                // n backslashes before a quote become 2n + 1: n already pushed, n + 1 more.
                out.extend(std::iter::repeat_n(backslash, run + 1));
            }
            run = 0;
        }
        out.push(c);
    }
    // Backslashes before the closing quote are doubled.
    out.extend(std::iter::repeat_n(backslash, run));
    out.push(u16::from(b'"'));
}

/// The `CREATE_UNICODE_ENVIRONMENT` block: `base` with `overrides` applied (names compared
/// ASCII-case-insensitively, as Windows does), sorted, each `NAME=value\0`, ending in `\0\0`.
#[cfg(any(windows, test))]
fn environment_block(
    base: impl Iterator<Item = (OsString, OsString)>,
    overrides: &[(OsString, OsString)],
) -> io::Result<Vec<u16>> {
    use std::collections::BTreeMap;
    let key_of = |k: &OsStr| -> Vec<u16> {
        k.to_string_lossy()
            .encode_utf16()
            .map(|c| {
                if (0x61..=0x7A).contains(&c) {
                    c - 0x20
                } else {
                    c
                }
            })
            .collect()
    };
    let mut vars: BTreeMap<Vec<u16>, (OsString, OsString)> = BTreeMap::new();
    for (k, v) in base.chain(overrides.iter().cloned()) {
        let ks = k.to_string_lossy();
        if ks.is_empty() || ks.contains('\0') || v.to_string_lossy().contains('\0') {
            return Err(invalid("bad environment variable"));
        }
        vars.insert(key_of(&k), (k, v));
    }
    let mut block = Vec::new();
    for (k, v) in vars.values() {
        block.extend(k.to_string_lossy().encode_utf16());
        block.push(u16::from(b'='));
        block.extend(v.to_string_lossy().encode_utf16());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(exe: &str, args: &[&str]) -> String {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        let v = command_line(Path::new(exe), &args).unwrap();
        assert_eq!(v.last(), Some(&0));
        String::from_utf16(&v[..v.len() - 1]).unwrap()
    }

    #[test]
    fn command_line_quoting_matches_the_msvc_rules() {
        assert_eq!(line(r"C:\a b\x.exe", &[]), r#""C:\a b\x.exe""#);
        assert_eq!(line("x", &["plain"]), r#""x" plain"#);
        assert_eq!(line("x", &[""]), r#""x" """#);
        assert_eq!(line("x", &["a b"]), r#""x" "a b""#);
        assert_eq!(line("x", &[r#"say "hi""#]), r#""x" "say \"hi\"""#);
        // Backslashes are literal unless they precede a quote.
        assert_eq!(line("x", &[r"C:\dir\"]), r#""x" C:\dir\"#);
        assert_eq!(line("x", &[r"C:\my dir\"]), r#""x" "C:\my dir\\""#);
        assert_eq!(line("x", &[r#"a\"b"#]), r#""x" "a\\\"b""#);
        assert_eq!(line("x", &["tab\there"]), "\"x\" \"tab\there\"");
        assert_eq!(line("x", &["--channel=12.16"]), r#""x" --channel=12.16"#);
    }

    #[test]
    fn command_line_refuses_what_it_cannot_express() {
        assert!(command_line(Path::new("a\"b"), &[]).is_err());
        assert!(command_line(Path::new("x"), &[OsString::from("a\0b")]).is_err());
        let long = vec![OsString::from("y".repeat(1000)); 40];
        assert!(command_line(Path::new("x"), &long).is_err());
    }

    #[test]
    fn environment_block_overrides_sorts_and_terminates() {
        let base = vec![
            (OsString::from("Path"), OsString::from("C:\\bin")),
            (OsString::from("B"), OsString::from("2")),
        ];
        let over = vec![
            (OsString::from("PATH"), OsString::from("D:\\x")),
            (OsString::from("A"), OsString::from("1")),
        ];
        let block = environment_block(base.into_iter(), &over).unwrap();
        let text = String::from_utf16(&block).unwrap();
        assert_eq!(text, "A=1\0B=2\0PATH=D:\\x\0\0");
        let empty = environment_block(std::iter::empty(), &[]).unwrap();
        assert_eq!(empty, vec![0, 0]);
        let bad = vec![(OsString::from(""), OsString::from("v"))];
        assert!(environment_block(std::iter::empty(), &bad).is_err());
    }

    /// Env var that makes `unit_child_block` act as a child (the pipe token).
    #[cfg(windows)]
    const UNIT_CHILD: &str = "RESINCORE_PLATFORM_UNIT_CHILD";

    /// Child side of `an_inheritable_handle_that_is_not_passed_stays_out`: blocks on the pipe.
    /// Does nothing in a normal run.
    #[cfg(windows)]
    #[test]
    fn unit_child_block() {
        let Ok(token) = std::env::var(UNIT_CHILD) else {
            return;
        };
        let code = match OsPipe::from_arg(&token) {
            Ok(mut p) => {
                let _ = p.write_all(b"up");
                let mut b = [0u8; 4];
                let _ = p.read(&mut b);
                0
            }
            Err(_) => 3,
        };
        std::process::exit(code);
    }

    /// The handle list, not just non-inheritable creation, keeps other handles out: a handle
    /// that IS inheritable but not passed must not reach the child.
    #[cfg(windows)]
    #[test]
    fn an_inheritable_handle_that_is_not_passed_stays_out() {
        use std::os::windows::io::AsRawHandle;
        if std::env::var_os(UNIT_CHILD).is_some() {
            return;
        }
        let (stray_read, stray_write) = ffi::pipe().unwrap();
        ffi::set_inherit(stray_write.as_raw_handle(), true).unwrap();

        let crate::pipe::ChannelPair { mut parent, child } =
            crate::pipe::ChannelPair::new().unwrap();
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.arg("process::tests::unit_child_block")
            .arg("--exact")
            .arg("-q");
        let token = cmd.pass_pipe(child).unwrap();
        cmd.env(UNIT_CHILD, token);
        let mut proc = ChildProcess::spawn(cmd).unwrap();
        let start = std::time::Instant::now();
        let mut got = Vec::new();
        let mut buf = [0u8; 4];
        while got.len() < 2 {
            match parent.try_read(&mut buf).unwrap() {
                Some(0) => panic!("child closed the pipe early"),
                Some(n) => got.extend_from_slice(&buf[..n]),
                None => {
                    assert!(start.elapsed() < Duration::from_secs(30), "child silent");
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
        assert_eq!(got, b"up");
        // The child is alive and blocked. If it had inherited the stray write end, the pipe
        // would stay open after we close ours.
        drop(stray_write);
        assert_eq!(ffi::pipe_available(&stray_read).unwrap(), None);
        assert_eq!(proc.try_wait().unwrap(), None);
        proc.kill().unwrap();
        assert!(
            proc.wait_timeout(Duration::from_secs(30))
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn command_limits_are_enforced() {
        let mut c = Command::new("x");
        c.env("A=B", "v");
        assert!(c.check_limits().is_err());
        let mut c = Command::new("x");
        c.env("K", "1").env("K", "2");
        assert_eq!(c.env_value("K"), Some(OsStr::new("2")));
        assert_eq!(c.env_value("L"), None);
        let mut c = Command::new("x");
        for _ in 0..=MAX_ARGS {
            c.arg("a");
        }
        assert!(c.check_limits().is_err());
        let mut c = Command::new("x");
        for _ in 0..MAX_PASSED_HANDLES {
            let shm = SharedMemory::create(16).unwrap();
            c.pass_shm(&shm).unwrap();
        }
        let shm = SharedMemory::create(16).unwrap();
        assert!(c.pass_shm(&shm).is_err());
    }

    #[test]
    fn exit_status_success() {
        assert!(ExitStatus::Code(0).success());
        assert!(!ExitStatus::Code(1).success());
        assert!(!ExitStatus::Signal(9).success());
    }
}
