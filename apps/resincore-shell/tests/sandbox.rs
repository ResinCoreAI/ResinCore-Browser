//! The renderer sandbox and the real binary (phase-3 design §14.2, §20.6). On Windows,
//! `resincore` is linked with its UI libraries delay-loaded (`build.rs`) so that it can start
//! with win32k system calls disabled from its first instruction, which is what a renderer
//! needs for win32k lockdown (`resincore_sandbox::WIN32K_LOCKDOWN`). These tests start it that
//! way, alone and on top of the full renderer confinement.
//!
//! On every OS, `resincore --type=<role> --sandbox-selftest --channel=<token>` is started
//! the way the browser starts that child (`prepare_spawn`), with probe targets from this
//! process (`ProbeTargets`), and must report the level ARCHITECTURE §5 allows here and every
//! escape blocked (design §20.7).

use std::fs;
use std::net::TcpListener;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use resincore_platform::{ChannelPair, ChildProcess, Command, ExitStatus, Stdio};
use resincore_sandbox::{ProbeTargets, Role, prepare_spawn};

const DEADLINE: Duration = Duration::from_secs(120);

/// A fresh directory under the user's temp directory (outside every sandbox), removed on
/// drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let p = std::env::temp_dir().join(format!(
            "resincore-selftest-{name}-{}-{nanos}",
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

/// What `resincore --sandbox-selftest` reported and how it ended.
struct Selftest {
    lines: Vec<String>,
    status: ExitStatus,
}

impl Selftest {
    fn dump(&self) -> String {
        format!(
            "status {:?}, resincore said:\n{}",
            self.status,
            self.lines.join("\n")
        )
    }

    fn level(&self) -> &str {
        self.lines
            .iter()
            .find_map(|l| l.strip_prefix("level: "))
            .unwrap_or("")
    }

    fn probes(&self) -> Vec<(&str, bool)> {
        self.lines
            .iter()
            .filter_map(|l| l.strip_prefix("probe "))
            .filter_map(|l| l.rsplit_once(": "))
            .map(|(name, v)| (name, v == "blocked"))
            .collect()
    }

    fn assert_blocked(&self, name: &str) {
        let found = self.probes().into_iter().find(|(n, _)| *n == name);
        assert!(
            matches!(found, Some((_, true))),
            "probe {name:?} not blocked; {}",
            self.dump()
        );
    }
}

/// Runs the real binary's self-test for `role` as the browser would start that child, with
/// `env` on top, and collects what it writes on its channel until it closes it.
/// `ChildProcess` kills and reaps the child on drop, also when an assertion fails.
fn selftest(role: Role, env: &[(&str, &str)]) -> Selftest {
    let name = match role {
        Role::Renderer => "renderer",
        Role::Network => "net",
    };
    let dir = TempDir::new(name);
    let file = dir.0.join("probe.txt");
    fs::write(&file, b"not for a sandboxed process").expect("write probe file");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");

    let pair = ChannelPair::new().expect("pipe");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_resincore"));
    cmd.arg(format!("--type={name}")).arg("--sandbox-selftest");
    let token = cmd.pass_pipe(pair.child).expect("pass pipe");
    cmd.arg(format!("--channel={token}"));
    // Windows: a job child gets no console, so no standard streams to inherit. Elsewhere its
    // stderr (seccomp denials included) goes to the test log.
    cmd.stdio(if cfg!(windows) {
        Stdio::Null
    } else {
        Stdio::Inherit
    });
    for (k, v) in env {
        cmd.env(k, v);
    }
    prepare_spawn(&mut cmd, role).expect("prepare_spawn");
    ProbeTargets {
        file: Some(file.clone()),
        dir: Some(dir.0.clone()),
        listener: (role == Role::Renderer).then_some(addr),
    }
    .apply(&mut cmd);
    let mut child = ChildProcess::spawn(cmd).expect("spawn resincore");
    let mut parent = pair.parent;

    let start = Instant::now();
    let mut bytes = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match parent.try_read(&mut buf) {
            Ok(Some(0)) | Err(_) => break,
            Ok(Some(n)) => bytes.extend_from_slice(&buf[..n]),
            Ok(None) => {
                assert!(
                    start.elapsed() < DEADLINE,
                    "resincore --type={name} --sandbox-selftest still running after \
                     {DEADLINE:?}; said:\n{}",
                    String::from_utf8_lossy(&bytes)
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
    let status = child
        .wait_timeout(Duration::from_secs(30))
        .expect("wait")
        .unwrap_or_else(|| {
            panic!(
                "resincore --type={name} --sandbox-selftest did not exit; said:\n{}",
                String::from_utf8_lossy(&bytes)
            )
        });
    let run = Selftest {
        lines: String::from_utf8_lossy(&bytes)
            .lines()
            .map(str::to_owned)
            .collect(),
        status,
    };
    // Nothing was created next to the probe file (Windows does not confine the network
    // process's files yet).
    if role == Role::Renderer || cfg!(unix) {
        let entries: Vec<String> = fs::read_dir(&dir.0)
            .expect("list temp dir")
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, ["probe.txt"], "{}", run.dump());
    }
    drop(listener);
    run
}

/// Probes every OS runs for `role`, in order.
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

/// The renderer level ARCHITECTURE §5 allows on this OS (design §20.7). On Linux CI (`CI`
/// set) the runner's AppArmor policy refuses user namespaces, so exactly
/// `Reduced(user namespace)`; on another Linux any reduced level (the kernel decides).
fn renderer_level_ok(level: &str) -> bool {
    if cfg!(windows) {
        if resincore_sandbox::WIN32K_LOCKDOWN {
            level == "Full"
        } else {
            level == "Reduced(win32k)"
        }
    } else if cfg!(target_os = "linux") {
        if std::env::var_os("CI").is_some() {
            level == "Reduced(user namespace)"
        } else {
            level.starts_with("Reduced(")
        }
    } else {
        level == "Full"
    }
}

/// The network level: Windows has the job and the mitigations but no restricted token yet.
fn network_level_ok(level: &str) -> bool {
    if cfg!(windows) {
        level == "Reduced(restricted token)"
    } else if cfg!(target_os = "linux") && std::env::var_os("CI").is_none() {
        // A kernel without Landlock gives Reduced(landlock).
        level == "Full" || level.starts_with("Reduced(")
    } else {
        level == "Full"
    }
}

fn check_renderer(run: &Selftest) {
    let level = run.level();
    println!("selftest renderer level: {level}");
    assert!(renderer_level_ok(level), "level {level:?}; {}", run.dump());
    let names: Vec<&str> = run.probes().into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, expected_probes(Role::Renderer), "{}", run.dump());
    for name in expected_probes(Role::Renderer) {
        run.assert_blocked(name);
    }
    assert_eq!(run.status, ExitStatus::Code(0), "{}", run.dump());
}

/// `resincore --type=renderer --sandbox-selftest`: the level this OS gives a renderer, and
/// every escape blocked.
#[test]
fn the_renderer_selftest_blocks_every_escape() {
    check_renderer(&selftest(Role::Renderer, &[]));
}

/// Linux: the same with every seccomp denial trapped and logged (`SECCOMP_LOG_ENV`). The
/// trap handler must make each denied call fail with EPERM exactly as the plain filter does,
/// so the file and process probes still see an error.
#[cfg(target_os = "linux")]
#[test]
fn the_renderer_selftest_blocks_every_escape_with_denials_logged() {
    check_renderer(&selftest(
        Role::Renderer,
        &[(resincore_sandbox::SECCOMP_LOG_ENV, "1")],
    ));
}

/// `resincore --type=net --sandbox-selftest`: the level this OS gives the network process.
/// It may not start processes anywhere; on Linux and macOS it cannot read or write outside
/// its own directory either. Windows does not confine its files yet (its level says so), so
/// there the exit code (1 when a probe is open) is not checked.
#[test]
fn the_network_selftest_reports_its_level() {
    let run = selftest(Role::Network, &[]);
    let level = run.level();
    println!("selftest network level: {level}");
    assert!(network_level_ok(level), "level {level:?}; {}", run.dump());
    let names: Vec<&str> = run.probes().into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, expected_probes(Role::Network), "{}", run.dump());
    run.assert_blocked("spawn process");
    if cfg!(unix) {
        for name in expected_probes(Role::Network) {
            run.assert_blocked(name);
        }
        assert_eq!(run.status, ExitStatus::Code(0), "{}", run.dump());
    } else {
        assert!(
            matches!(run.status, ExitStatus::Code(0 | 1)),
            "{}",
            run.dump()
        );
    }
}

#[cfg(windows)]
mod windows {
    use std::time::Duration;

    use resincore_platform::process::SpawnSandbox;
    use resincore_platform::{ChildProcess, Command, ExitStatus, Stdio};
    use resincore_sandbox::{Role, prepare_spawn};

    /// Runs `resincore --version` under `sandbox` and returns how it ended.
    fn version_under(sandbox: SpawnSandbox) -> ExitStatus {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_resincore"));
        cmd.arg("--version").stdio(Stdio::Null).sandbox(sandbox);
        let mut child = ChildProcess::spawn(cmd).expect("spawn resincore");
        match child.wait_timeout(Duration::from_secs(60)).expect("wait") {
            Some(s) => s,
            None => {
                let _ = child.kill();
                panic!("resincore --version did not exit within 60 s");
            }
        }
    }

    fn assert_started(status: ExitStatus) {
        // 0xC0000142 (STATUS_DLL_INIT_FAILED) means a UI library was loaded at start-up.
        let shown = match status {
            ExitStatus::Code(c) => format!("exit code {:#x}", c as u32),
            other => format!("{other:?}"),
        };
        assert_eq!(status, ExitStatus::Code(0), "resincore ended with {shown}");
    }

    #[test]
    fn resincore_starts_with_win32k_lockdown() {
        assert_started(version_under(SpawnSandbox {
            win32k_lockdown: true,
            ..SpawnSandbox::default()
        }));
    }

    #[test]
    fn resincore_starts_as_a_locked_down_renderer() {
        let mut probe = Command::new(env!("CARGO_BIN_EXE_resincore"));
        prepare_spawn(&mut probe, Role::Renderer).expect("prepare_spawn");
        let mut sandbox = probe.sandbox_settings().clone();
        sandbox.win32k_lockdown = true;
        assert_started(version_under(sandbox));
    }
}
