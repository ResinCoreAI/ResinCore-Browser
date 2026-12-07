//! The CLI runs without a display (phase-2 design §3 rules 2 and 3): `--version`, `dump`,
//! `render` and `fetch` with `DISPLAY` and `WAYLAND_DISPLAY` removed (on Linux that leaves
//! `winit` nothing to connect to), and `winit` is used by `open.rs` alone. The real window is
//! tested by hand and by the `#[ignore]` test at the end.

mod common;

use std::process::{Command, Output};

use common::{Reply, Server, code, response, static10};

/// `resincore` with no display variables and a clean locale.
fn headless(args: &[&str]) -> Output {
    let mut c: Command = common::resincore();
    for v in ["DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET"] {
        c.env_remove(v);
    }
    c.args(args).output().expect("run resincore")
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn temp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("resincore-headless-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir.join(name)
}

#[test]
fn version_and_dump_without_display() {
    let v = headless(&["--version"]);
    assert_eq!(code(&v), 0, "stderr: {}", stderr(&v));
    assert!(String::from_utf8_lossy(&v.stdout).starts_with("resincore "));

    let page = static10("en-article.html");
    let d = headless(&["dump", page.to_str().expect("path")]);
    assert_eq!(code(&d), 0, "stderr: {}", stderr(&d));
    assert!(!d.stdout.is_empty());
}

#[test]
fn render_png_without_display() {
    let page = static10("th-news.html");
    let out = temp("th-news.png");
    let out_s = out.to_str().expect("path");
    let r = headless(&[
        "render",
        page.to_str().expect("path"),
        "--png",
        out_s,
        "--width",
        "640",
        "--height",
        "480",
    ]);
    assert_eq!(code(&r), 0, "stderr: {}", stderr(&r));
    let png = std::fs::read(&out).expect("PNG written");
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    // IHDR: width 640, height 480, 8-bit RGBA.
    assert_eq!(&png[12..16], b"IHDR");
    assert_eq!(&png[16..24], &[0, 0, 2, 128, 0, 0, 1, 224]);
    assert_eq!(&png[24..26], &[8, 6]);

    // --full: the height follows the page.
    let r = headless(&[
        "render",
        page.to_str().expect("path"),
        "--png",
        out_s,
        "--width",
        "300",
        "--full",
    ]);
    assert_eq!(code(&r), 0, "stderr: {}", stderr(&r));
    let png = std::fs::read(&out).expect("PNG written");
    let height = u32::from_be_bytes(png[20..24].try_into().expect("4 bytes"));
    assert!(height > 480, "full page height {height}");
    let _ = std::fs::remove_file(&out);

    // Exit codes are the ones of `dump`.
    assert_eq!(code(&headless(&["render"])), 2);
    assert_eq!(code(&headless(&["render", "a.html"])), 2);
    assert_eq!(
        code(&headless(&[
            "render", "a.html", "--png", out_s, "--width", "0"
        ])),
        2
    );
    let missing = static10("no-such-page.html");
    assert_eq!(
        code(&headless(&[
            "render",
            missing.to_str().expect("path"),
            "--png",
            out_s
        ])),
        1
    );
    assert_eq!(
        code(&headless(&["render", "ftp://example.com/", "--png", out_s])),
        3
    );
}

/// `resincore fetch` uses the exit codes of `dump` (phase-0 table).
#[test]
fn fetch_exit_codes() {
    let server = Server::start(|req| match req.path() {
        "/ok" => Reply::Send(response("200 OK", "Content-Type: text/plain\r\n", b"hello")),
        "/gone" => Reply::Send(response("404 Not Found", "", b"not here")),
        "/loop" => Reply::Send(response("302 Found", "Location: /loop\r\n", b"")),
        _ => Reply::Send(b"this is not HTTP\r\n\r\n".to_vec()),
    });
    let ok = headless(&["fetch", &server.url("/ok")]);
    assert_eq!(code(&ok), 0, "stderr: {}", stderr(&ok));
    assert_eq!(ok.stdout, b"hello");
    // 0: any complete response, with a warning for 4xx/5xx; the body is still written.
    let gone = headless(&["fetch", &server.url("/gone")]);
    assert_eq!(code(&gone), 0);
    assert_eq!(gone.stdout, b"not here");
    assert!(stderr(&gone).contains("HTTP 404"), "{}", stderr(&gone));
    // 2: bad arguments.
    assert_eq!(code(&headless(&["fetch"])), 2);
    assert_eq!(code(&headless(&["fetch", "--bogus", "http://a/"])), 2);
    assert_eq!(code(&headless(&["fetch", "http://a/", "http://b/"])), 2);
    assert_eq!(code(&headless(&["fetch", "http://a/", "-o"])), 2);
    // 3: bad URL or scheme.
    assert_eq!(code(&headless(&["fetch", "ftp://example.com/"])), 3);
    assert_eq!(code(&headless(&["fetch", "http://exa mple.com/"])), 3);
    assert_eq!(code(&headless(&["fetch", "no-scheme.example"])), 3);
    // 4: nothing listens on a port that was just released.
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        l.local_addr().expect("addr").port()
    };
    let refused = headless(&["fetch", &format!("http://127.0.0.1:{port}/")]);
    assert_eq!(code(&refused), 4, "stderr: {}", stderr(&refused));
    // 6: malformed response; 7: redirect loop.
    assert_eq!(code(&headless(&["fetch", &server.url("/bad")])), 6);
    assert_eq!(code(&headless(&["fetch", &server.url("/loop")])), 7);
    // 1: the output file cannot be written.
    let dir = temp("no-such-dir").join("out.bin");
    let o = headless(&[
        "fetch",
        &server.url("/ok"),
        "-o",
        dir.to_str().expect("path"),
    ]);
    assert_eq!(code(&o), 1, "stderr: {}", stderr(&o));
}

/// `resincore fetch` against an `https` server that answers the handshake with plain text.
#[test]
fn fetch_tls_failure() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let thread = std::thread::spawn(move || {
        use std::io::{Read, Write};
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n");
        }
    });
    let out = headless(&["fetch", &format!("https://localhost:{port}/")]);
    let _ = thread.join();
    assert_eq!(code(&out), 5, "stderr: {}", stderr(&out));
}

/// Only `open.rs` and the window module (`src/window/`, design §15) name `winit`: the other
/// commands and the child roles cannot initialise it.
#[test]
fn winit_only_in_open() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut dirs = vec![src.clone()];
    let mut seen = false;
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).expect("src") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                dirs.push(path);
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("read");
            let rel = path.strip_prefix(&src).expect("under src");
            let name = rel.to_string_lossy().replace('\\', "/");
            let uses = text
                .lines()
                .any(|l| !l.trim_start().starts_with("//") && l.contains("winit::"));
            let allowed = name == "open.rs" || name.starts_with("window/");
            seen |= uses;
            assert!(!uses || allowed, "{name} names winit");
            assert!(
                !text.contains("#![windows_subsystem"),
                "{name}: no windows_subsystem (it hides the CLI output)"
            );
        }
    }
    assert!(seen, "no source names winit: update this test");
}

/// On Linux with no display, `open` fails cleanly with exit code 9 instead of panicking.
#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn open_without_display_exits_9() {
    let page = static10("en-article.html");
    let o = headless(&[
        "open",
        "--exit-after-first-frame",
        page.to_str().expect("path"),
    ]);
    assert_eq!(code(&o), 9, "stderr: {}", stderr(&o));
}

/// The real window (design §3 rule 3: needs a display, run by hand with
/// `cargo test -p patina-shell --test headless -- --ignored`): it opens, presents the first
/// frame and reports the time.
#[test]
#[ignore = "needs a display"]
fn open_presents_first_frame() {
    let page = static10("th-news.html");
    let o = common::run(&[
        "open",
        "--exit-after-first-frame",
        page.to_str().expect("path"),
    ]);
    assert_eq!(code(&o), 0, "stderr: {}", stderr(&o));
    let err = stderr(&o);
    let us: u64 = err
        .lines()
        .find_map(|l| l.strip_prefix("first_frame_us "))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or_else(|| panic!("no first_frame_us line in {err}"));
    assert!(us > 0);
}
