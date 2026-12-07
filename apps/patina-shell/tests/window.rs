//! The browser window on the CI machines that have a desktop (Windows and macOS): `open` and
//! `view` with `--exit-after-first-frame` open a real window, present the first frame and exit
//! 0. The first frame waits for no renderer and no network: `open` asks for the page only
//! after it. Linux CI has no display; there `open` exits 9 (`headless.rs`). What a person
//! checks by hand (typing Thai, IME candidate windows, the clipboard with other apps) is in
//! the WP-SH hand-off report, after design §20.7 row SH.

#![cfg(any(windows, target_os = "macos"))]

mod common;

use std::io::Read;
use std::process::{Child, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use common::static10;

/// Longest a first frame may take on a CI machine before the test gives up.
const TIMEOUT: Duration = Duration::from_secs(60);

/// A child process that is killed and waited for when dropped, so a failed assertion never
/// leaves a window behind.
struct Guard(Child);

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Run `resincore <args>` and wait (at most [`TIMEOUT`]) for it to exit: its exit code and
/// stderr.
fn run_window(args: &[&str]) -> (i32, String) {
    let child = common::resincore()
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn resincore");
    let mut guard = Guard(child);
    let start = Instant::now();
    let status = loop {
        if let Some(status) = guard.0.try_wait().expect("try_wait") {
            break status;
        }
        if start.elapsed() >= TIMEOUT {
            // Kill it first so its stderr can be read to the end.
            let _ = guard.0.kill();
            let _ = guard.0.wait();
            let mut err = String::new();
            if let Some(mut pipe) = guard.0.stderr.take() {
                let _ = pipe.read_to_string(&mut err);
            }
            panic!("resincore {args:?} did not exit within {TIMEOUT:?}; stderr: {err}");
        }
        thread::sleep(Duration::from_millis(20));
    };
    let mut err = String::new();
    if let Some(mut pipe) = guard.0.stderr.take() {
        let _ = pipe.read_to_string(&mut err);
    }
    (status.code().unwrap_or(-1), err)
}

/// The `first_frame_us` value printed on stderr.
fn first_frame_us(err: &str) -> u64 {
    err.lines()
        .find_map(|l| l.strip_prefix("first_frame_us "))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or_else(|| panic!("no first_frame_us line in {err}"))
}

#[test]
fn open_presents_first_frame_and_exits() {
    let page = static10("th-news.html");
    let page = page.to_str().expect("path");
    for args in [
        &["open", "--exit-after-first-frame", page][..],
        &["open", "--exit-after-first-frame", "--single-process", page][..],
        // No page: the new tab's address bar.
        &["open", "--exit-after-first-frame"][..],
        // A URL nobody serves: the first frame does not wait for the network.
        &["open", "--exit-after-first-frame", "http://127.0.0.1:9/"][..],
    ] {
        let (code, err) = run_window(args);
        assert_eq!(code, 0, "resincore {args:?}: {err}");
        assert!(first_frame_us(&err) > 0, "{args:?}");
    }
}

#[test]
fn view_presents_first_frame_and_exits() {
    let page = static10("en-article.html");
    let (code, err) = run_window(&[
        "view",
        "--exit-after-first-frame",
        page.to_str().expect("path"),
    ]);
    assert_eq!(code, 0, "{err}");
    assert!(first_frame_us(&err) > 0);
}
