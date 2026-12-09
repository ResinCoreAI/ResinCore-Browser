//! Helpers shared by the shell's integration tests: running the `resincore` binary with a
//! clean locale environment, reading `tests/data/static-10/MANIFEST.toml`, and a small
//! in-process HTTP/1.1 server on `127.0.0.1:0`. Each test binary uses a different subset.
#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Workspace root (two levels above this package).
pub fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// `tests/data/static-10/<rel>` under the workspace root.
pub fn static10(rel: &str) -> PathBuf {
    root().join("tests/data/static-10").join(rel)
}

/// Variables that feed the locale default of the encoding sniffer; removed from every run
/// so that the developer's environment cannot change a golden.
const LOCALE_VARS: &[&str] = &["RESINCORE_LOCALE", "LC_ALL", "LC_CTYPE", "LANG"];

/// A `resincore` command with no locale variables set.
pub fn resincore() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_resincore"));
    for v in LOCALE_VARS {
        c.env_remove(v);
    }
    c.env_remove("RESINCORE_BENCH_REPORT");
    c.env_remove("RESINCORE_BENCH_HOLD");
    c
}

/// Run `resincore` with `args` and a clean locale environment.
pub fn run(args: &[&str]) -> Output {
    resincore().args(args).output().expect("run resincore")
}

/// Exit code of a finished run (-1 if killed by a signal).
pub fn code(o: &Output) -> i32 {
    o.status.code().unwrap_or(-1)
}

/// The `--stats` JSON line of a run's stderr, parsed.
pub fn stats(o: &Output) -> resincore_testutil::json::Value {
    let err = String::from_utf8_lossy(&o.stderr);
    let line = err
        .lines()
        .find(|l| l.starts_with('{'))
        .unwrap_or_else(|| panic!("no --stats line in stderr:\n{err}"));
    resincore_testutil::json::parse(line).unwrap_or_else(|e| panic!("bad JSON {line}: {e:?}"))
}

/// A string field of a parsed `--stats` object.
pub fn field(v: &resincore_testutil::json::Value, key: &str) -> String {
    let f = v.get(key).unwrap_or_else(|| panic!("no {key}"));
    f.as_str()
        .or_else(|| f.as_bool().map(|b| b.to_string()))
        .or_else(|| f.as_f64().map(|n| n.to_string()))
        .unwrap_or_else(|| panic!("{key} is not a scalar"))
}

/// One `[[page]]` of `MANIFEST.toml`.
#[derive(Clone, Debug, Default)]
pub struct Page {
    pub file: String,
    pub encoding: String,
    pub content_type: String,
    pub host: String,
    pub expected_encoding: String,
    pub expected_source: String,
}

impl Page {
    /// File name without `.html`.
    pub fn stem(&self) -> &str {
        self.file.strip_suffix(".html").unwrap_or(&self.file)
    }
}

/// The pages of `MANIFEST.toml`, in order (only the string fields used by the tests).
pub fn manifest() -> Vec<Page> {
    let text = std::fs::read_to_string(static10("MANIFEST.toml")).expect("MANIFEST.toml");
    let mut pages: Vec<Page> = Vec::new();
    for line in text.lines().map(str::trim) {
        if line == "[[page]]" {
            pages.push(Page::default());
            continue;
        }
        let Some(page) = pages.last_mut() else {
            continue;
        };
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let Some(value) = value
            .trim()
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
        else {
            continue;
        };
        let value = value.to_owned();
        match key.trim() {
            "file" => page.file = value,
            "encoding" => page.encoding = value,
            "content_type" => page.content_type = value,
            "host" => page.host = value,
            "expected_encoding" => page.expected_encoding = value,
            "expected_source" => page.expected_source = value,
            _ => {}
        }
    }
    assert_eq!(pages.len(), 10, "static-10 has ten pages");
    pages
}

/// Compare `actual` with the golden file `expected/<name>`; with `RESINCORE_BLESS=1` write it
/// instead. On a mismatch the message shows the first differing line.
pub fn check_golden(name: &str, actual: &[u8]) {
    let path = static10("expected").join(name);
    if std::env::var_os("RESINCORE_BLESS").is_some_and(|v| v == "1") {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir expected");
        std::fs::write(&path, actual).expect("write golden");
        return;
    }
    let expected = std::fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "{}: {e}; create it with `RESINCORE_BLESS=1 cargo test -p resincore-shell --test static10` \
             and review it (tests/data/static-10/README.md)",
            path.display()
        )
    });
    if expected != actual {
        let e = String::from_utf8_lossy(&expected);
        let a = String::from_utf8_lossy(actual);
        let (n, (el, al)) = e
            .lines()
            .chain(std::iter::repeat("<end of file>"))
            .zip(a.lines().chain(std::iter::repeat("<end of file>")))
            .enumerate()
            .find(|(_, (x, y))| x != y)
            .unwrap_or((0, ("?", "?")));
        panic!(
            "{name} differs from the golden at line {}:\n  golden: {el}\n  actual: {al}",
            n + 1
        );
    }
}

/// The part of a text dump before the `Links:` list (the list depends on the base URL).
pub fn before_links(text: &str) -> &str {
    match text.find("\nLinks:\n") {
        Some(i) => &text[..i],
        None => text,
    }
}

/// What the server does with one request.
pub enum Reply {
    /// Write these bytes and keep the connection open.
    Send(Vec<u8>),
}

/// One request as the server saw it.
#[derive(Clone, Debug)]
pub struct Seen {
    /// Index of the connection it arrived on (accept order).
    pub conn: usize,
    /// The request head, as text.
    pub head: String,
}

impl Seen {
    /// The request target of the request line.
    pub fn path(&self) -> &str {
        self.head.split(' ').nth(1).unwrap_or("")
    }
}

type Handler = dyn Fn(&Seen) -> Reply + Send + Sync;

/// A keep-alive HTTP/1.1 server whose replies come from a handler closure. It counts
/// accepted connections and records every request head.
pub struct Server {
    addr: SocketAddr,
    accepts: Arc<AtomicUsize>,
    seen: Arc<Mutex<Vec<Seen>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    pub fn start(handler: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let accepts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let handler: Arc<Handler> = Arc::new(handler);
        let thread = {
            let (accepts, seen, stop) = (accepts.clone(), seen.clone(), stop.clone());
            thread::spawn(move || {
                for stream in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = stream else { continue };
                    let conn = accepts.fetch_add(1, Ordering::SeqCst);
                    let (handler, seen) = (handler.clone(), seen.clone());
                    thread::spawn(move || serve(stream, conn, &*handler, &seen));
                }
            })
        };
        Server {
            addr,
            accepts,
            seen,
            stop,
            thread: Some(thread),
        }
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    pub fn accepts(&self) -> usize {
        self.accepts.load(Ordering::SeqCst)
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().expect("lock").clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr); // wake the accept loop
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn serve(mut stream: TcpStream, conn: usize, handler: &Handler, seen: &Mutex<Vec<Seen>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let mut pending = Vec::new();
    loop {
        // Requests here never have a body: read up to the blank line.
        let end = loop {
            if let Some(i) = pending.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
            let mut buf = [0u8; 4096];
            match stream.read(&mut buf) {
                Ok(0) | Err(_) => return,
                Ok(n) => pending.extend_from_slice(&buf[..n]),
            }
            // A TLS ClientHello (the network service's HTTPS-first attempt of an `http:`
            // URL) gets bytes that are not TLS, so it falls back to `http:` at once instead
            // of waiting for the read timeout.
            if pending.first() == Some(&0x16) {
                let _ = stream.write_all(
                    b"HTTP/1.1 400 Bad Request

",
                );
                return;
            }
        };
        let head = String::from_utf8_lossy(&pending[..end]).into_owned();
        pending.drain(..end);
        let request = Seen { conn, head };
        seen.lock().expect("lock").push(request.clone());
        match handler(&request) {
            Reply::Send(bytes) => {
                if stream.write_all(&bytes).is_err() {
                    let _ = stream.shutdown(Shutdown::Both);
                    return;
                }
            }
        }
    }
}

/// A response with a status line, extra header lines and a `Content-Length` body.
pub fn response(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body);
    out
}
