//! Cross-process tests: the test binary spawns itself as the child.
//!
//! The child is this same executable run as `<exe> child_main --exact`, with the role in an
//! environment variable and handle tokens in more variables (libtest rejects unknown
//! arguments). `child_main` does nothing in a normal run, and every spawning test returns at
//! once inside a child, so a missing filter can never multiply processes. Every wait and read
//! has a deadline; a stuck child is killed and the test fails.

use std::time::{Duration, Instant};

use resincore_platform::{ChannelPair, ChildProcess, Command, ExitStatus, OsPipe, SharedMemory};

const ROLE: &str = "RESINCORE_PLATFORM_TEST_ROLE";
const TOKEN_A: &str = "RESINCORE_PLATFORM_TEST_TOKEN_A";
const TOKEN_B: &str = "RESINCORE_PLATFORM_TEST_TOKEN_B";
const DEADLINE: Duration = Duration::from_secs(30);

/// Bytes the parent writes into the read-only region; the child checks them.
fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 7 % 251) as u8).collect()
}

const CHILD_REPLY: &[u8] = b"written by the child process";

fn is_child() -> bool {
    std::env::var_os(ROLE).is_some()
}

fn child_command(role: &str) -> Command {
    let exe = std::env::current_exe().expect("current_exe");
    let mut c = Command::new(exe);
    c.arg("child_main")
        .arg("--exact")
        .arg("--test-threads=1")
        .arg("-q")
        .env(ROLE, role);
    c
}

/// Waits for the child with a deadline; kills it and panics if it does not end.
fn wait_or_kill(child: &mut ChildProcess) -> ExitStatus {
    match child.wait_timeout(DEADLINE).expect("wait") {
        Some(s) => s,
        None => {
            let _ = child.kill();
            panic!("child {} did not exit within {DEADLINE:?}", child.id());
        }
    }
}

/// Reads exactly `n` bytes, or fewer if the stream ends, polling with `try_read` up to the
/// deadline.
fn read_some(pipe: &mut OsPipe, n: usize) -> Vec<u8> {
    let start = Instant::now();
    let mut out = Vec::new();
    let mut buf = vec![0u8; 4096];
    while out.len() < n {
        match pipe.try_read(&mut buf).expect("try_read") {
            Some(0) => break,
            Some(k) => out.extend_from_slice(&buf[..k]),
            None => {
                assert!(start.elapsed() < DEADLINE, "no data from child");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
    out
}

/// Waits until the stream ends (`try_read` reports end of stream), discarding data.
fn wait_for_eof(pipe: &mut OsPipe) {
    let start = Instant::now();
    let mut buf = [0u8; 256];
    loop {
        match pipe.try_read(&mut buf).expect("try_read") {
            Some(0) => return,
            Some(_) => {}
            None => {
                assert!(start.elapsed() < DEADLINE, "stream did not end");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Child side

/// Entry point of the child process. In a normal test run (no role set) it returns at once.
#[test]
fn child_main() {
    let Some(role) = std::env::var_os(ROLE) else {
        return;
    };
    let code = match role.to_str() {
        Some("shm") => child_shm(),
        Some("echo") => child_echo(),
        Some("bye") => child_bye(),
        Some("block") => child_block(),
        Some("hold") => child_hold(),
        Some("exit42") => 42,
        _ => 90,
    };
    std::process::exit(code);
}

fn env(key: &str) -> Option<String> {
    std::env::var(key).ok()
}

/// Reads the read-only region (token A), checks the pattern and that it cannot write it,
/// then writes a reply into the writable region (token B).
fn child_shm() -> i32 {
    let (Some(a), Some(b)) = (env(TOKEN_A), env(TOKEN_B)) else {
        return 10;
    };
    let Ok(ro) = SharedMemory::from_arg(&a) else {
        return 11;
    };
    if ro.is_writable() {
        return 12;
    }
    let Ok(mut view) = ro.map() else {
        return 13;
    };
    if view.to_vec() != pattern(ro.len()) {
        return 14;
    }
    if view.write_at(0, b"x").is_ok() {
        return 15;
    }
    // The same token cannot be adopted twice.
    if SharedMemory::from_arg(&a).is_ok() {
        return 16;
    }
    let Ok(rw) = SharedMemory::from_arg(&b) else {
        return 17;
    };
    let Ok(mut out) = rw.map() else {
        return 18;
    };
    if out.write_at(100, CHILD_REPLY).is_err() {
        return 19;
    }
    0
}

/// Echoes every byte back, each incremented by one, until the parent closes its end.
fn child_echo() -> i32 {
    let Some(t) = env(TOKEN_A) else {
        return 20;
    };
    let Ok(mut pipe) = OsPipe::from_arg(&t) else {
        return 21;
    };
    let mut buf = [0u8; 1024];
    loop {
        match pipe.read(&mut buf) {
            Ok(0) => return 0,
            Ok(n) => {
                let reply: Vec<u8> = buf[..n].iter().map(|b| b.wrapping_add(1)).collect();
                if pipe.write_all(&reply).is_err() {
                    return 22;
                }
            }
            Err(_) => return 23,
        }
    }
}

/// Says goodbye and exits with code 7 while the parent still holds its end.
fn child_bye() -> i32 {
    let Some(t) = env(TOKEN_A) else {
        return 30;
    };
    let Ok(pipe) = OsPipe::from_arg(&t) else {
        return 31;
    };
    if pipe.write_all(b"bye").is_err() {
        return 32;
    }
    7
}

/// Blocks reading the pipe until killed (or until the parent closes it).
fn child_block() -> i32 {
    let Some(t) = env(TOKEN_A) else {
        return 40;
    };
    let Ok(mut pipe) = OsPipe::from_arg(&t) else {
        return 41;
    };
    if pipe.write_all(b"ready").is_err() {
        return 42;
    }
    let mut buf = [0u8; 16];
    let _ = pipe.read(&mut buf);
    43
}

/// Like `child_block`, holding 32 MiB of touched memory while it waits.
fn child_hold() -> i32 {
    let block = std::hint::black_box(vec![7u8; 32 << 20]);
    let code = child_block();
    std::hint::black_box(&block);
    code
}

// ---------------------------------------------------------------------------------------------
// Parent side

#[test]
fn shared_memory_round_trip_across_a_child() {
    if is_child() {
        return;
    }
    let len = 1 << 20;
    let mut input = SharedMemory::create(len).unwrap();
    let mut w = input.map().unwrap();
    w.write_at(0, &pattern(len)).unwrap();
    let input_ro = input.seal_read_only().unwrap();
    let reply = SharedMemory::create(4096).unwrap();
    let reply_view = reply.map().unwrap();

    let mut cmd = child_command("shm");
    let a = cmd.pass_shm(&input_ro).unwrap();
    let b = cmd.pass_shm(&reply).unwrap();
    cmd.env(TOKEN_A, a).env(TOKEN_B, b);
    let mut child = ChildProcess::spawn(cmd).unwrap();
    assert_eq!(wait_or_kill(&mut child), ExitStatus::Code(0));

    let mut got = vec![0u8; CHILD_REPLY.len()];
    reply_view.read_at(100, &mut got).unwrap();
    assert_eq!(got, CHILD_REPLY);
}

#[test]
fn pipe_round_trip_and_eof_when_the_parent_closes() {
    if is_child() {
        return;
    }
    let ChannelPair { mut parent, child } = ChannelPair::new().unwrap();
    let mut cmd = child_command("echo");
    let t = cmd.pass_pipe(child).unwrap();
    cmd.env(TOKEN_A, t);
    let mut proc = ChildProcess::spawn(cmd).unwrap();

    let msg: Vec<u8> = (0..10_000u32).map(|i| (i % 200) as u8).collect();
    parent.write_all(&msg).unwrap();
    let echoed = read_some(&mut parent, msg.len());
    let expect: Vec<u8> = msg.iter().map(|b| b + 1).collect();
    assert!(echoed == expect, "echo mismatch");
    assert_eq!(
        proc.try_wait().unwrap(),
        None,
        "child should still be running"
    );

    // Closing our end is the child's end of stream; it exits 0.
    drop(parent);
    assert_eq!(wait_or_kill(&mut proc), ExitStatus::Code(0));
}

#[test]
fn pipe_reports_eof_after_the_child_exits() {
    if is_child() {
        return;
    }
    let ChannelPair { mut parent, child } = ChannelPair::new().unwrap();
    let mut cmd = child_command("bye");
    let t = cmd.pass_pipe(child).unwrap();
    cmd.env(TOKEN_A, t);
    let mut proc = ChildProcess::spawn(cmd).unwrap();
    assert_eq!(read_some(&mut parent, 3), b"bye");
    assert_eq!(wait_or_kill(&mut proc), ExitStatus::Code(7));
    // Our copy of the child's end was moved into the command and closed after the spawn, so
    // the child's exit closes the last write end.
    wait_for_eof(&mut parent);
    let mut buf = [0u8; 4];
    assert_eq!(parent.read(&mut buf).unwrap(), 0);
    assert_eq!(
        parent.write_all(b"too late").unwrap_err().kind(),
        std::io::ErrorKind::BrokenPipe
    );
}

#[test]
fn exit_code_is_reported() {
    if is_child() {
        return;
    }
    let mut proc = ChildProcess::spawn(child_command("exit42")).unwrap();
    assert!(proc.id() > 0);
    assert_eq!(wait_or_kill(&mut proc), ExitStatus::Code(42));
    // The status is cached; kill after exit is a no-op.
    assert_eq!(proc.try_wait().unwrap(), Some(ExitStatus::Code(42)));
    proc.kill().unwrap();
    assert_eq!(proc.wait().unwrap(), ExitStatus::Code(42));
}

#[test]
fn kill_ends_a_blocked_child() {
    if is_child() {
        return;
    }
    let ChannelPair { mut parent, child } = ChannelPair::new().unwrap();
    let mut cmd = child_command("block");
    let t = cmd.pass_pipe(child).unwrap();
    cmd.env(TOKEN_A, t);
    let mut proc = ChildProcess::spawn(cmd).unwrap();
    assert_eq!(read_some(&mut parent, 5), b"ready");
    assert_eq!(proc.try_wait().unwrap(), None);
    proc.kill().unwrap();
    let status = wait_or_kill(&mut proc);
    assert!(!status.success());
    #[cfg(windows)]
    assert_eq!(
        status,
        ExitStatus::Code(resincore_platform::process::KILLED_EXIT_CODE)
    );
    #[cfg(unix)]
    assert_eq!(status, ExitStatus::Signal(9));
    wait_for_eof(&mut parent);
}

#[test]
fn memory_of_a_child_is_measured() {
    if is_child() {
        return;
    }
    let ChannelPair { mut parent, child } = ChannelPair::new().unwrap();
    let mut cmd = child_command("hold");
    let t = cmd.pass_pipe(child).unwrap();
    cmd.env(TOKEN_A, t);
    let mut proc = ChildProcess::spawn(cmd).unwrap();
    assert_eq!(read_some(&mut parent, 5), b"ready");
    let bytes = proc.private_bytes().expect("child memory");
    eprintln!("child holding 32 MiB: {bytes} private bytes");
    assert!(bytes >= 28 << 20, "{bytes}");
    assert!(bytes < resincore_platform::memory::physical_memory().unwrap());
    proc.kill().unwrap();
    wait_or_kill(&mut proc);
    // Reaped: its pid may be another process's now.
    assert!(proc.private_bytes().is_err());
}

#[test]
fn dropping_a_running_child_kills_it() {
    if is_child() {
        return;
    }
    let ChannelPair { mut parent, child } = ChannelPair::new().unwrap();
    let mut cmd = child_command("block");
    let t = cmd.pass_pipe(child).unwrap();
    cmd.env(TOKEN_A, t);
    let proc = ChildProcess::spawn(cmd).unwrap();
    assert_eq!(read_some(&mut parent, 5), b"ready");
    drop(proc);
    // The child is gone, so its end of the pipe is closed.
    wait_for_eof(&mut parent);
}

#[test]
fn spawning_a_missing_executable_fails_cleanly() {
    if is_child() {
        return;
    }
    let dir = std::env::temp_dir().join("resincore-platform-no-such-dir-7f3a");
    let ChannelPair { child, .. } = ChannelPair::new().unwrap();
    let mut cmd = Command::new(dir.join("missing.exe"));
    cmd.pass_pipe(child).unwrap();
    assert!(ChildProcess::spawn(cmd).is_err());
}

#[test]
fn a_child_can_inherit_the_standard_streams() {
    if is_child() {
        return;
    }
    // The child's libtest may print a line or two to our stdout; that is expected.
    let mut cmd = child_command("exit42");
    cmd.stdio(resincore_platform::Stdio::Inherit);
    let mut proc = ChildProcess::spawn(cmd).unwrap();
    assert_eq!(wait_or_kill(&mut proc), ExitStatus::Code(42));
}
