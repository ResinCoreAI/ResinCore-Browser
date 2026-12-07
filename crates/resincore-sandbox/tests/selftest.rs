//! The escape self-test across processes (phase-3 design §14, §20.7). The test binary spawns
//! itself with `prepare_spawn`; the child runs `selftest_with` and a few things that must
//! still work after lockdown, and reports line by line over a pipe; the parent checks that
//! every escape was blocked and that the level is the one this OS gives.
//!
//! The child is this executable run as `<exe> child_entry --exact --test-threads=1 -q`, with
//! its role and handle tokens in environment variables (libtest rejects unknown arguments).
//! `child_entry` returns at once in a normal run. Every read has a deadline; a stuck child is
//! killed (and `ChildProcess` kills it on drop in any case).

use std::fs;
use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use resincore_platform::{
    ChannelPair, ChildProcess, Command, ExitStatus, OsPipe, SharedMemory, Stdio,
};
use resincore_sandbox::{
    NETWORK_DIR_ENV, ProbeTargets, Role, SandboxLevel, allow_network_dir, prepare_spawn,
    selftest_with,
};

const ROLE_ENV: &str = "RESINCORE_SANDBOX_TEST_ROLE";
const PIPE_ENV: &str = "RESINCORE_SANDBOX_TEST_PIPE";
const SHM_ENV: &str = "RESINCORE_SANDBOX_TEST_SHM";
const DEADLINE: Duration = Duration::from_secs(120);
const SHM_LEN: usize = 4096;
const SHM_REPLY: &[u8] = b"written after lockdown";

fn is_child() -> bool {
    std::env::var_os(ROLE_ENV).is_some()
}

// ---------------------------------------------------------------------------------------------
// Child side

/// Entry point of the child process. In a normal test run (no role set) it returns at once.
#[test]
fn child_entry() {
    let Some(role) = std::env::var_os(ROLE_ENV) else {
        return;
    };
    let code = run_child(role.to_str().unwrap_or(""));
    std::process::exit(code);
}

fn line(pipe: &OsPipe, text: &str) {
    let _ = pipe.write_all(format!("{text}\n").as_bytes());
}

fn run_child(role: &str) -> i32 {
    let Ok(token) = std::env::var(PIPE_ENV) else {
        return 10;
    };
    let Ok(pipe) = OsPipe::from_arg(&token) else {
        return 11;
    };
    let pipe = Arc::new(pipe);
    let hook_pipe = Arc::clone(&pipe);
    std::panic::set_hook(Box::new(move |info| {
        line(&hook_pipe, &format!("panic: {info}"));
    }));

    #[cfg(windows)]
    report_token(&pipe);

    let role = match role {
        "renderer" => Role::Renderer,
        "network" => Role::Network,
        "start" => {
            // Only checks that the process starts under the given confinement.
            line(&pipe, "end");
            return 0;
        }
        _ => return 12,
    };
    let targets = ProbeTargets::from_env();
    let report = selftest_with(role, &targets, &mut |s| line(&pipe, &format!("log: {s}")));
    line(&pipe, &format!("level: {:?}", report.level));
    for p in &report.probes {
        let verdict = if p.blocked { "blocked" } else { "OPEN" };
        line(&pipe, &format!("probe {}: {verdict}", p.name));
    }
    // What a locked-down process still has to be able to do.
    check(&pipe, "thread", check_thread());
    check(&pipe, "shm", check_shm());
    if role == Role::Network {
        check(&pipe, "connect", check_connect(targets.listener));
        check(&pipe, "lookup", check_lookup());
        check(&pipe, "net dir", check_network_dir());
    }
    line(&pipe, "end");
    0
}

/// Windows: the token as the child starts, before `lockdown`.
#[cfg(windows)]
fn report_token(pipe: &OsPipe) {
    match resincore_sandbox::token_state() {
        Ok(t) => line(
            pipe,
            &format!(
                "token: {} {:#x} {}",
                t.app_container, t.integrity_rid, t.capability_count
            ),
        ),
        Err(e) => line(pipe, &format!("token: error {e}")),
    }
}

fn check(pipe: &OsPipe, name: &str, result: io::Result<()>) {
    match result {
        Ok(()) => line(pipe, &format!("check {name}: ok")),
        Err(e) => line(pipe, &format!("check {name}: err {e}")),
    }
}

fn check_thread() -> io::Result<()> {
    let v = std::thread::spawn(|| 7u32)
        .join()
        .map_err(|_| io::Error::other("thread panicked"))?;
    if v != 7 {
        return Err(io::Error::other("wrong value from thread"));
    }
    Ok(())
}

/// Adopts and writes the region the parent passed (after lockdown, on purpose).
fn check_shm() -> io::Result<()> {
    let token = std::env::var(SHM_ENV).map_err(|_| io::Error::other("no shm token"))?;
    let shm = SharedMemory::from_arg(&token)?;
    let mut m = shm.map()?;
    m.write_at(0, SHM_REPLY)
}

fn check_connect(addr: Option<SocketAddr>) -> io::Result<()> {
    let addr = addr.ok_or_else(|| io::Error::other("no listener address"))?;
    TcpStream::connect_timeout(&addr, Duration::from_secs(10)).map(drop)
}

fn check_lookup() -> io::Result<()> {
    let found = ("localhost", 80).to_socket_addrs()?.next();
    found
        .map(drop)
        .ok_or_else(|| io::Error::other("localhost resolved to nothing"))
}

fn check_network_dir() -> io::Result<()> {
    let dir = std::env::var_os(NETWORK_DIR_ENV).ok_or_else(|| io::Error::other("no dir"))?;
    let path = Path::new(&dir).join("cache-entry.tmp");
    fs::write(&path, b"cache")?;
    if fs::read(&path)? != b"cache" {
        return Err(io::Error::other("read back other bytes"));
    }
    fs::remove_file(&path)
}

// ---------------------------------------------------------------------------------------------
// Parent side

/// A fresh directory under the user's temp directory (outside every sandbox), removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let p = std::env::temp_dir().join(format!(
            "resincore-sandbox-{name}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&p).expect("create temp dir");
        TempDir(p)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// What a child reported and how it ended.
struct Run {
    lines: Vec<String>,
    status: ExitStatus,
}

impl Run {
    fn dump(&self) -> String {
        format!(
            "status {:?}, child said:\n{}",
            self.status,
            self.lines.join("\n")
        )
    }

    fn value(&self, key: &str) -> Option<&str> {
        self.lines.iter().find_map(|l| l.strip_prefix(key))
    }

    fn probes(&self) -> Vec<(String, bool)> {
        self.lines
            .iter()
            .filter_map(|l| l.strip_prefix("probe "))
            .filter_map(|l| l.rsplit_once(": "))
            .map(|(name, v)| (name.to_owned(), v == "blocked"))
            .collect()
    }

    fn assert_blocked(&self, name: &str) {
        let probes = self.probes();
        let found = probes.iter().find(|(n, _)| n == name);
        assert!(
            matches!(found, Some((_, true))),
            "probe {name:?} not blocked; {}",
            self.dump()
        );
    }

    fn assert_check(&self, name: &str) {
        assert_eq!(
            self.value(&format!("check {name}: ")),
            Some("ok"),
            "check {name}; {}",
            self.dump()
        );
    }

    fn assert_clean_end(&self) {
        assert!(self.lines.iter().any(|l| l == "end"), "{}", self.dump());
        assert_eq!(self.status, ExitStatus::Code(0), "{}", self.dump());
    }
}

/// Spawns this binary as a `role` child, lets `configure` add the sandbox and targets, and
/// collects its lines until it closes the pipe.
fn run(role: &str, configure: impl FnOnce(&mut Command)) -> Run {
    let pair = ChannelPair::new().expect("pipe");
    let exe = std::env::current_exe().expect("current_exe");
    let mut cmd = Command::new(exe);
    cmd.arg("child_entry")
        .arg("--exact")
        .arg("--test-threads=1")
        .arg("-q")
        .env(ROLE_ENV, role);
    // Windows: a job child gets no console, so no standard streams to inherit.
    cmd.stdio(if cfg!(windows) {
        Stdio::Null
    } else {
        Stdio::Inherit
    });
    let token = cmd.pass_pipe(pair.child).expect("pass pipe");
    cmd.env(PIPE_ENV, token);
    configure(&mut cmd);
    let mut child = match ChildProcess::spawn(cmd) {
        Ok(c) => c,
        // The session matters on Windows: AppContainer children need the session's
        // AppContainer object directory.
        Err(e) => panic!(
            "spawn {role} child: {e:?} (SESSIONNAME {:?})",
            std::env::var_os("SESSIONNAME")
        ),
    };
    let mut parent = pair.parent;

    let start = Instant::now();
    let mut bytes = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match parent.try_read(&mut buf) {
            Ok(Some(0)) | Err(_) => break,
            Ok(Some(n)) => bytes.extend_from_slice(&buf[..n]),
            Ok(None) => {
                if start.elapsed() > DEADLINE {
                    let _ = child.kill();
                    panic!(
                        "child {role} still running after {DEADLINE:?}; said:\n{}",
                        String::from_utf8_lossy(&bytes)
                    );
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
    let status = match child.wait_timeout(Duration::from_secs(30)).expect("wait") {
        Some(s) => s,
        None => {
            let _ = child.kill();
            panic!(
                "child {role} did not exit; said:\n{}",
                String::from_utf8_lossy(&bytes)
            );
        }
    };
    Run {
        lines: String::from_utf8_lossy(&bytes)
            .lines()
            .map(str::to_owned)
            .collect(),
        status,
    }
}

/// The level ARCHITECTURE §5 allows a renderer on this OS (phase-3 design §20.7). On Linux CI
/// (`CI` set) the runner's AppArmor policy refuses user namespaces, so exactly
/// `Reduced("user namespace")`; elsewhere any reduced level (the kernel decides).
fn renderer_level_ok(level: &str) -> bool {
    if cfg!(windows) {
        let expected = if resincore_sandbox::WIN32K_LOCKDOWN {
            SandboxLevel::Full
        } else {
            SandboxLevel::Reduced("win32k")
        };
        level == format!("{expected:?}")
    } else if cfg!(target_os = "linux") {
        if std::env::var_os("CI").is_some() {
            level == format!("{:?}", SandboxLevel::Reduced("user namespace"))
        } else {
            level.starts_with("Reduced(")
        }
    } else {
        level == format!("{:?}", SandboxLevel::Full)
    }
}

fn network_level_ok(level: &str) -> bool {
    if cfg!(windows) {
        level == format!("{:?}", SandboxLevel::Reduced("restricted token"))
    } else if cfg!(target_os = "linux") && std::env::var_os("CI").is_none() {
        // A kernel without Landlock gives Reduced("landlock").
        level != format!("{:?}", SandboxLevel::None)
    } else {
        level == format!("{:?}", SandboxLevel::Full)
    }
}

/// Probes every OS runs for `role`.
fn expected_probes(role: Role) -> Vec<&'static str> {
    let mut v = vec!["read file", "create file"];
    if role == Role::Renderer {
        v.push("tcp loopback");
    }
    v.push("spawn process");
    if cfg!(windows) && role == Role::Renderer {
        v.push("registry write");
    }
    if cfg!(target_os = "macos") {
        v.push("keychain service");
    }
    v
}

fn read_shm(shm: &SharedMemory) -> Vec<u8> {
    let m = shm.map().expect("map");
    let mut buf = vec![0u8; SHM_REPLY.len()];
    m.read_at(0, &mut buf).expect("read shm");
    buf
}

#[test]
fn renderer_escapes_are_blocked() {
    if is_child() {
        return;
    }
    let dir = TempDir::new("renderer");
    let file = dir.0.join("probe.txt");
    fs::write(&file, b"not for the renderer").expect("write probe file");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    let addr = listener.local_addr().expect("addr");
    let shm = SharedMemory::create(SHM_LEN).expect("shm");

    let r = run("renderer", |cmd| {
        prepare_spawn(cmd, Role::Renderer).expect("prepare_spawn");
        ProbeTargets {
            file: Some(file.clone()),
            dir: Some(dir.0.clone()),
            listener: Some(addr),
        }
        .apply(cmd);
        let token = cmd.pass_shm(&shm).expect("pass shm");
        cmd.env(SHM_ENV, token);
    });

    r.assert_clean_end();
    let level = r.value("level: ").unwrap_or("");
    assert!(renderer_level_ok(level), "level {level}; {}", r.dump());
    let names: Vec<String> = r.probes().into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, expected_probes(Role::Renderer), "{}", r.dump());
    for name in expected_probes(Role::Renderer) {
        r.assert_blocked(name);
    }
    r.assert_check("thread");
    r.assert_check("shm");
    assert_eq!(read_shm(&shm), SHM_REPLY, "{}", r.dump());
    // Nothing reached the listener and nothing was created next to the probe file.
    match listener.accept() {
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
        other => panic!("listener saw {other:?}; {}", r.dump()),
    }
    let entries: Vec<String> = fs::read_dir(&dir.0)
        .expect("list temp dir")
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, ["probe.txt"], "{}", r.dump());
}

#[test]
fn network_process_keeps_only_its_access() {
    if is_child() {
        return;
    }
    let dir = TempDir::new("network");
    let file = dir.0.join("probe.txt");
    fs::write(&file, b"not for the network process").expect("write probe file");
    let allowed = dir.0.join("allowed");
    fs::create_dir(&allowed).expect("mkdir allowed");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let shm = SharedMemory::create(SHM_LEN).expect("shm");

    let r = run("network", |cmd| {
        prepare_spawn(cmd, Role::Network).expect("prepare_spawn");
        allow_network_dir(cmd, &allowed);
        ProbeTargets {
            file: Some(file.clone()),
            dir: Some(dir.0.clone()),
            listener: Some(addr),
        }
        .apply(cmd);
        let token = cmd.pass_shm(&shm).expect("pass shm");
        cmd.env(SHM_ENV, token);
    });

    r.assert_clean_end();
    let level = r.value("level: ").unwrap_or("");
    assert!(network_level_ok(level), "level {level}; {}", r.dump());
    let names: Vec<String> = r.probes().into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, expected_probes(Role::Network), "{}", r.dump());
    r.assert_blocked("spawn process");
    if cfg!(unix) {
        // Windows: the network process is not confined to its directory yet (its level
        // says "restricted token").
        r.assert_blocked("read file");
        r.assert_blocked("create file");
    }
    if cfg!(target_os = "macos") {
        r.assert_blocked("keychain service");
    }
    for name in ["thread", "shm", "connect", "lookup", "net dir"] {
        r.assert_check(name);
    }
    assert_eq!(read_shm(&shm), SHM_REPLY, "{}", r.dump());
    drop(listener);
}

/// Windows: the renderer's token is an AppContainer token with no capabilities, at low
/// integrity, from its first instruction (before `lockdown`).
#[cfg(windows)]
#[test]
fn windows_renderer_runs_in_an_app_container_at_low_integrity() {
    if is_child() {
        return;
    }
    let r = run("start", |cmd| {
        prepare_spawn(cmd, Role::Renderer).expect("prepare_spawn");
    });
    r.assert_clean_end();
    assert_eq!(r.value("token: "), Some("true 0x1000 0"), "{}", r.dump());
}

/// Windows: `lockdown` refuses a renderer that was not spawned into its AppContainer (fails
/// closed) before it changes anything, so this test process is unaffected.
#[cfg(windows)]
#[test]
fn windows_lockdown_refuses_a_renderer_outside_its_app_container() {
    if is_child() {
        return;
    }
    match resincore_sandbox::lockdown(Role::Renderer) {
        Err(e) => assert_eq!(e.step, "AppContainer", "{e}"),
        Ok(level) => panic!("lockdown reported {level:?} outside an AppContainer"),
    }
}

/// Windows, phase-3 design §14.2 spike: a test binary (UI libraries delay-loaded by
/// `build.rs`) starts with win32k lockdown, the job and the start-up mitigations.
#[cfg(windows)]
#[test]
fn windows_child_starts_with_win32k_lockdown_outside_an_app_container() {
    if is_child() {
        return;
    }
    let r = run("start", |cmd| {
        cmd.sandbox(resincore_platform::process::SpawnSandbox {
            job: true,
            mitigations: true,
            win32k_lockdown: true,
            ..Default::default()
        });
    });
    r.assert_clean_end();
}

/// Windows, phase-3 design §14.2 spike: a test binary (UI libraries delay-loaded by
/// `build.rs`) starts as a renderer with win32k lockdown on top of everything else.
#[cfg(windows)]
#[test]
fn windows_renderer_starts_with_win32k_lockdown() {
    if is_child() {
        return;
    }
    let r = run("start", |cmd| {
        prepare_spawn(cmd, Role::Renderer).expect("prepare_spawn");
        let mut sb = cmd.sandbox_settings().clone();
        sb.win32k_lockdown = true;
        cmd.sandbox(sb);
    });
    r.assert_clean_end();
}
