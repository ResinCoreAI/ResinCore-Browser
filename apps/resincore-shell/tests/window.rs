//! The browser window on the CI machines that have a desktop (Windows and macOS): `open` and
//! `view` with `--exit-after-first-frame` open a real window, present the first frame and exit
//! 0. The first frame waits for no renderer and no network: `open` asks for the page only
//! after it. Linux CI has no display; there `open` exits 9 (`headless.rs`). What a person
//! checks by hand (typing Thai, IME candidate windows, the clipboard with other apps) is in
//! the WP-SH hand-off report, after design §20.7 row SH.
//!
//! In its default mode `open` runs renderers and the network in child processes (design §13),
//! started after the first frame and killed and waited for when the window closes. Every run
//! here gets a temporary `--profile`. The children inherit the browser's stderr, so the test's
//! stderr pipe reaching its end soon after the browser exited shows that no child process was
//! left behind; the process ids `--exit-after-load` prints are also checked one by one, by
//! OS means (`tasklist` on Windows, `ps` on macOS).

#![cfg(any(windows, target_os = "macos"))]

mod common;

use std::io::{Read, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use common::static10;

/// Longest a first frame (or a page load) may take on a CI machine before the test gives up.
const TIMEOUT: Duration = Duration::from_secs(60);
/// Longest the stderr pipe may stay open after the browser exited (only a process left
/// behind keeps it open).
const CHILDREN_GONE: Duration = Duration::from_secs(20);

/// The tests start windows and child processes; one at a time keeps the checks of child
/// processes independent of each other.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// A child process that is killed and waited for when dropped, so a failed assertion never
/// leaves a window behind.
struct Guard(Child);

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A temporary profile directory, removed when dropped (the runner's real profile is never
/// used).
struct TempProfile(PathBuf);

impl TempProfile {
    fn new(name: &str) -> TempProfile {
        let dir =
            std::env::temp_dir().join(format!("resincore-window-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temporary profile");
        TempProfile(dir)
    }

    fn arg(&self) -> &str {
        self.0.to_str().expect("the temporary directory is UTF-8")
    }
}

impl Drop for TempProfile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Run `resincore <args>` and wait (at most [`TIMEOUT`]) for it to exit, then (at most
/// [`CHILDREN_GONE`]) for its stderr to end: its exit code and stderr. A child process left
/// behind holds the inherited stderr open and fails the test.
fn run_window(args: &[&str]) -> (i32, String) {
    let child = common::resincore()
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn resincore");
    let mut guard = Guard(child);
    let mut pipe = guard.0.stderr.take().expect("stderr pipe");
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut err = Vec::new();
        let _ = pipe.read_to_end(&mut err);
        let _ = tx.send(String::from_utf8_lossy(&err).into_owned());
    });
    let start = Instant::now();
    let status = loop {
        if let Some(status) = guard.0.try_wait().expect("try_wait") {
            break status;
        }
        if start.elapsed() >= TIMEOUT {
            // Kill it first so that its stderr ends.
            let _ = guard.0.kill();
            let _ = guard.0.wait();
            let err = rx.recv_timeout(CHILDREN_GONE).unwrap_or_default();
            panic!("resincore {args:?} did not exit within {TIMEOUT:?}; stderr: {err}");
        }
        thread::sleep(Duration::from_millis(20));
    };
    let Ok(err) = rx.recv_timeout(CHILDREN_GONE) else {
        panic!(
            "resincore {args:?} exited ({status}) but its stderr stayed open for \
             {CHILDREN_GONE:?}: a child process was left behind"
        );
    };
    (status.code().unwrap_or(-1), err)
}

/// The `first_frame_us` value printed on stderr.
fn first_frame_us(err: &str) -> u64 {
    err.lines()
        .find_map(|l| l.strip_prefix("first_frame_us "))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or_else(|| panic!("no first_frame_us line in {err}"))
}

fn report(line: &str) {
    // Straight to the test's stderr, so it shows in the CI log even when the test passes.
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// Whether process `pid` runs, by `tasklist`.
#[cfg(windows)]
fn pid_alive(pid: u32) -> bool {
    let filter = format!("PID eq {pid}");
    let out = std::process::Command::new("tasklist")
        .args(["/FI", filter.as_str(), "/NH", "/FO", "CSV"])
        .output()
        .expect("run tasklist");
    String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
}

/// Whether process `pid` runs (a zombie does not), by `ps`.
#[cfg(not(windows))]
fn pid_alive(pid: u32) -> bool {
    let pid = pid.to_string();
    let out = std::process::Command::new("ps")
        .args(["-p", pid.as_str(), "-o", "stat="])
        .output()
        .expect("run ps");
    let stat = String::from_utf8_lossy(&out.stdout);
    let stat = stat.trim();
    out.status.success() && !stat.is_empty() && !stat.starts_with('Z')
}

/// A loopback HTTP/1.1 server: `/<rrggbb>` is a page with that background colour. A TLS
/// ClientHello (the HTTPS-first attempt) gets bytes that are not TLS, so the network process
/// falls back to `http:` at once.
fn serve() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    thread::spawn(move || {
        for s in listener.incoming().flatten() {
            thread::spawn(move || answer(s));
        }
    });
    port
}

fn answer(mut s: TcpStream) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        let n = match s.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        head.extend_from_slice(&buf[..n]);
        if head.first() == Some(&0x16) {
            let _ = s.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n");
            return;
        }
        if head.windows(4).any(|w| w == b"\r\n\r\n") || head.len() > 16 * 1024 {
            break;
        }
    }
    let text = String::from_utf8_lossy(&head);
    let path = text.split_whitespace().nth(1).unwrap_or("/");
    let colour = path.trim_start_matches('/');
    let body = format!(
        "<!doctype html><title>{colour}</title>\
         <body style='margin:0;background:#{colour}'><div style='height:100px'></div></body>"
    );
    let reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = s.write_all(reply.as_bytes());
}

#[test]
fn open_presents_first_frame_and_exits() {
    let _serial = serial();
    let profile = TempProfile::new("first-frame");
    let p = profile.arg();
    let page = static10("th-news.html");
    let page = page.to_str().expect("path");
    for args in [
        // Default mode: child processes, none started before the first frame.
        &["open", "--exit-after-first-frame", "--profile", p, page][..],
        &[
            "open",
            "--exit-after-first-frame",
            "--single-process",
            "--profile",
            p,
            page,
        ][..],
        // No page: the new tab's address bar.
        &["open", "--exit-after-first-frame", "--profile", p][..],
        // A URL nobody serves: the first frame does not wait for the network.
        &[
            "open",
            "--exit-after-first-frame",
            "--profile",
            p,
            "http://127.0.0.1:9/",
        ][..],
    ] {
        let (code, err) = run_window(args);
        assert_eq!(code, 0, "resincore {args:?}: {err}");
        let us = first_frame_us(&err);
        assert!(us > 0, "{args:?}");
        report(&format!("window.first_frame_us {us} for {args:?}"));
    }
    // No network process ran before the window closed: it would have made `network` in the
    // profile.
    assert!(
        !profile.0.join("network").exists(),
        "a network process started before the first frame"
    );
}

/// The default mode for real: the page of a loopback server loads in a renderer process and
/// the network process, then the browser closes its window and every child is gone.
#[test]
fn open_loads_in_child_processes_and_leaves_none_behind() {
    // A failed lockdown is a warning here: the sandboxed run is the next test.
    load_in_children("load", &["--no-sandbox"]);
}

/// The same as the user gets it, without `--no-sandbox`: both children run sandboxed (a
/// sandbox that cannot be applied would show an error page instead, and say so on stderr).
#[test]
fn open_loads_in_sandboxed_child_processes_and_leaves_none_behind() {
    let err = load_in_children("sandboxed", &[]);
    assert!(
        !err.contains("sandbox could not be applied") && !err.contains("without a sandbox"),
        "{err}"
    );
}

/// `open --exit-after-load` of a loopback page with `flags`, in child processes; checks that
/// every child is gone afterwards and returns the browser's stderr.
fn load_in_children(tag: &str, flags: &[&str]) -> String {
    let _serial = serial();
    assert!(pid_alive(std::process::id()), "the process check works");
    let profile = TempProfile::new(tag);
    let port = serve();
    let url = format!("http://127.0.0.1:{port}/00ff00");
    let started = Instant::now();
    let mut args = vec!["open", "--exit-after-load"];
    args.extend_from_slice(flags);
    args.extend_from_slice(&["--profile", profile.arg(), url.as_str()]);
    let (code, err) = run_window(&args);
    assert_eq!(code, 0, "{err}");
    assert!(err.lines().any(|l| l == "loaded page"), "{err}");
    let pids: Vec<u32> = err
        .lines()
        .find_map(|l| l.strip_prefix("child_pids"))
        .map(|rest| {
            rest.split_whitespace()
                .filter_map(|p| p.parse().ok())
                .collect()
        })
        .unwrap_or_else(|| panic!("no child_pids line in {err}"));
    assert!(
        pids.len() >= 2,
        "a renderer and the network process: {pids:?}\n{err}"
    );
    assert!(!pids.contains(&std::process::id()));
    let left: Vec<u32> = pids.iter().copied().filter(|p| pid_alive(*p)).collect();
    assert!(left.is_empty(), "child processes left behind: {left:?}");
    // The network process kept its data under the profile given.
    assert!(
        profile.0.join("network").is_dir(),
        "no network directory in {}",
        profile.0.display()
    );
    let key = if flags.is_empty() {
        "window.load_in_sandboxed_children_ms"
    } else {
        "window.load_in_children_ms"
    };
    report(&format!(
        "{key} {} (start, load, close)",
        started.elapsed().as_millis()
    ));
    err
}

#[test]
fn view_presents_first_frame_and_exits() {
    let _serial = serial();
    let page = static10("en-article.html");
    let (code, err) = run_window(&[
        "view",
        "--exit-after-first-frame",
        page.to_str().expect("path"),
    ]);
    assert_eq!(code, 0, "{err}");
    assert!(first_frame_us(&err) > 0);
}
