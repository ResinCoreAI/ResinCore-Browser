//! Keep-alive and connection pool behaviour against an in-process server on
//! `127.0.0.1:0`. No test here touches the internet.

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use patina_net::{Client, Error, PoolConfig};

/// What the server does with one request.
enum Reply {
    /// Write these bytes and keep the connection open.
    Send(Vec<u8>),
    /// Write these bytes (possibly none) and close the connection.
    SendClose(Vec<u8>),
}

/// One request as the server saw it.
#[derive(Clone, Debug)]
struct Seen {
    /// Index of the connection it arrived on (accept order).
    conn: usize,
    /// Index across all connections (arrival order).
    global: usize,
    /// The request head, as text.
    head: String,
}

type Handler = dyn Fn(&Seen) -> Reply + Send + Sync;

struct Server {
    addr: SocketAddr,
    accepts: Arc<AtomicUsize>,
    seen: Arc<Mutex<Vec<Seen>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    fn start(handler: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let accepts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let handler: Arc<Handler> = Arc::new(handler);
        let requests = Arc::new(AtomicUsize::new(0));
        let thread = {
            let (accepts, seen, stop) = (accepts.clone(), seen.clone(), stop.clone());
            thread::spawn(move || {
                for stream in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = stream else { continue };
                    let conn = accepts.fetch_add(1, Ordering::SeqCst);
                    let (handler, seen, requests) =
                        (handler.clone(), seen.clone(), requests.clone());
                    thread::spawn(move || serve(stream, conn, &*handler, &seen, &requests));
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

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    fn accepts(&self) -> usize {
        self.accepts.load(Ordering::SeqCst)
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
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

fn serve(
    mut stream: TcpStream,
    conn: usize,
    handler: &Handler,
    seen: &Mutex<Vec<Seen>>,
    requests: &AtomicUsize,
) {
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
        };
        let head = String::from_utf8_lossy(&pending[..end]).into_owned();
        pending.drain(..end);
        let request = Seen {
            conn,
            global: requests.fetch_add(1, Ordering::SeqCst),
            head,
        };
        seen.lock().unwrap().push(request.clone());
        match handler(&request) {
            Reply::Send(bytes) => {
                if stream.write_all(&bytes).is_err() {
                    return;
                }
            }
            Reply::SendClose(bytes) => {
                let _ = stream.write_all(&bytes);
                let _ = stream.shutdown(Shutdown::Both);
                return;
            }
        }
    }
}

fn ok(body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

fn client() -> Client {
    Client::new().timeout(Duration::from_secs(10))
}

#[test]
fn sequential_requests_reuse_one_connection() {
    let server = Server::start(|r| Reply::Send(ok(&format!("n{}", r.global))));
    let client = client();
    for i in 0..3 {
        let response = client.get(&server.url("/")).unwrap();
        assert_eq!(response.text(), format!("n{i}"));
        assert!(!response.content_decoded);
    }
    assert_eq!(server.accepts(), 1);
    // Keep-alive requests carry no `Connection` header and ask for identity.
    for seen in server.seen() {
        let head = seen.head.to_ascii_lowercase();
        assert!(!head.contains("connection:"), "{head}");
        assert!(head.contains("accept-encoding: identity\r\n"), "{head}");
    }
}

#[test]
fn chunked_responses_are_reused() {
    let server = Server::start(|_| {
        Reply::Send(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhi\r\n0\r\n\r\n".to_vec(),
        )
    });
    let client = client();
    for _ in 0..3 {
        assert_eq!(client.get(&server.url("/")).unwrap().text(), "hi");
    }
    assert_eq!(server.accepts(), 1);
}

#[test]
fn clones_share_the_pool_but_separate_clients_do_not() {
    let server = Server::start(|_| Reply::Send(ok("x")));
    let a = client();
    a.get(&server.url("/")).unwrap();
    a.clone().get(&server.url("/")).unwrap();
    assert_eq!(server.accepts(), 1);
    client().get(&server.url("/")).unwrap();
    assert_eq!(server.accepts(), 2);
}

#[test]
fn connection_close_opens_a_new_connection() {
    let server = Server::start(|_| {
        Reply::SendClose(
            b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 1\r\n\r\nx".to_vec(),
        )
    });
    let client = client();
    for _ in 0..3 {
        assert_eq!(client.get(&server.url("/")).unwrap().text(), "x");
    }
    assert_eq!(server.accepts(), 3);
}

#[test]
fn no_pool_sends_connection_close() {
    let server = Server::start(|r| {
        if r.head
            .to_ascii_lowercase()
            .contains("connection: close\r\n")
        {
            Reply::SendClose(ok("closed"))
        } else {
            Reply::Send(ok("open"))
        }
    });
    let client = client().no_pool();
    assert_eq!(client.get(&server.url("/")).unwrap().text(), "closed");
    assert_eq!(client.get(&server.url("/")).unwrap().text(), "closed");
    assert_eq!(server.accepts(), 2);
}

#[test]
fn accept_compressed_false_still_asks_for_identity() {
    let server = Server::start(|_| Reply::Send(ok("x")));
    client()
        .accept_compressed(false)
        .get(&server.url("/"))
        .unwrap();
    client()
        .accept_compressed(true)
        .get(&server.url("/"))
        .unwrap();
    let seen = server.seen();
    assert_eq!(seen.len(), 2);
    for s in seen {
        assert!(
            s.head.contains("Accept-Encoding: identity\r\n"),
            "{}",
            s.head
        );
    }
}

#[test]
fn idle_connection_closed_by_server_is_replaced() {
    // The server closes each connection right after its first response,
    // without saying so: the client pools it and must notice.
    let server = Server::start(|_| Reply::SendClose(ok("x")));
    let client = client();
    client.get(&server.url("/")).unwrap();
    thread::sleep(Duration::from_millis(100));
    assert_eq!(client.get(&server.url("/")).unwrap().text(), "x");
    assert_eq!(server.accepts(), 2);
}

#[test]
fn stale_connection_is_retried_once() {
    // Connection 0 answers its first request, then closes when the second
    // arrives without answering (the server timed it out at the same
    // moment). The client sees EOF before any response byte on a reused
    // connection and retries once on a new connection.
    let server = Server::start(|r| match (r.conn, r.global) {
        (0, 0) => Reply::Send(ok("first")),
        (0, _) => Reply::SendClose(Vec::new()),
        _ => Reply::Send(ok("retried")),
    });
    let client = client();
    assert_eq!(client.get(&server.url("/")).unwrap().text(), "first");
    assert_eq!(client.get(&server.url("/")).unwrap().text(), "retried");
    assert_eq!(server.accepts(), 2);
    let seen = server.seen();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[2].conn, 1);
}

#[test]
fn retry_happens_only_once() {
    // Every connection after the first serves nothing: the retry fails too
    // and the error is returned rather than retried again.
    let server = Server::start(|r| match r.global {
        0 => Reply::Send(ok("first")),
        _ => Reply::SendClose(Vec::new()),
    });
    let client = client();
    client.get(&server.url("/")).unwrap();
    assert!(client.get(&server.url("/")).is_err());
    assert_eq!(server.accepts(), 2);
}

#[test]
fn fresh_connection_failure_is_not_retried() {
    let server = Server::start(|_| Reply::SendClose(Vec::new()));
    assert!(client().get(&server.url("/")).is_err());
    assert_eq!(server.accepts(), 1);
}

#[test]
fn close_mid_body_errors_without_retry() {
    let server = Server::start(|r| match r.global {
        0 => Reply::Send(ok("first")),
        _ => Reply::SendClose(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npartial".to_vec()),
    });
    let client = client();
    client.get(&server.url("/")).unwrap();
    let err = client.get(&server.url("/")).unwrap_err();
    assert!(matches!(err, Error::Protocol(_)), "{err:?}");
    assert_eq!(server.accepts(), 1);
    assert_eq!(server.seen().len(), 2);
}

#[test]
fn surplus_bytes_prevent_reuse() {
    let server = Server::start(|_| {
        let mut bytes = ok("ok");
        bytes.extend_from_slice(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nbogus");
        Reply::Send(bytes)
    });
    let client = client();
    assert_eq!(client.get(&server.url("/")).unwrap().text(), "ok");
    assert_eq!(client.get(&server.url("/")).unwrap().text(), "ok");
    assert_eq!(server.accepts(), 2);
}

#[test]
fn read_until_close_is_never_reused() {
    let server = Server::start(|_| Reply::SendClose(b"HTTP/1.1 200 OK\r\n\r\nall of it".to_vec()));
    let client = client();
    assert_eq!(client.get(&server.url("/")).unwrap().text(), "all of it");
    assert_eq!(client.get(&server.url("/")).unwrap().text(), "all of it");
    assert_eq!(server.accepts(), 2);
}

#[test]
fn http10_keep_alive_rules() {
    let keep = Server::start(|_| {
        Reply::Send(
            b"HTTP/1.0 200 OK\r\nConnection: keep-alive\r\nContent-Length: 2\r\n\r\nok".to_vec(),
        )
    });
    let client = client();
    client.get(&keep.url("/")).unwrap();
    client.get(&keep.url("/")).unwrap();
    assert_eq!(keep.accepts(), 1, "HTTP/1.0 with keep-alive is reused");

    // Without `Connection: keep-alive` an HTTP/1.0 response ends the
    // connection, even if the server leaves it open.
    let plain =
        Server::start(|_| Reply::Send(b"HTTP/1.0 200 OK\r\nContent-Length: 2\r\n\r\nok".to_vec()));
    client.get(&plain.url("/")).unwrap();
    client.get(&plain.url("/")).unwrap();
    assert_eq!(
        plain.accepts(),
        2,
        "HTTP/1.0 without keep-alive is not reused"
    );
}

#[test]
fn keep_alive_timeout_zero_disables_reuse() {
    let server = Server::start(|_| {
        Reply::Send(
            b"HTTP/1.1 200 OK\r\nKeep-Alive: timeout=0\r\nContent-Length: 1\r\n\r\nx".to_vec(),
        )
    });
    let client = client();
    client.get(&server.url("/")).unwrap();
    client.get(&server.url("/")).unwrap();
    assert_eq!(server.accepts(), 2);
}

#[test]
fn idle_timeout_expires_connections() {
    let server = Server::start(|_| Reply::Send(ok("x")));
    let client = client().pool(PoolConfig {
        idle_timeout: Duration::from_millis(50),
        ..PoolConfig::default()
    });
    client.get(&server.url("/")).unwrap();
    thread::sleep(Duration::from_millis(150));
    client.get(&server.url("/")).unwrap();
    assert_eq!(server.accepts(), 2);
}

#[test]
fn max_requests_per_connection_is_enforced() {
    let server = Server::start(|_| Reply::Send(ok("x")));
    let client = client().pool(PoolConfig {
        max_requests_per_connection: 2,
        ..PoolConfig::default()
    });
    for _ in 0..5 {
        client.get(&server.url("/")).unwrap();
    }
    assert_eq!(server.accepts(), 3);
}

#[test]
fn max_idle_per_host_is_enforced() {
    // Three requests are held in flight together (the server answers only
    // when all three arrived), so three connections exist at once. Only two
    // may stay idle afterwards, so a second round of three needs exactly
    // one new connection.
    let barrier = Arc::new(Barrier::new(3));
    let server = {
        let barrier = barrier.clone();
        Server::start(move |_| {
            barrier.wait();
            Reply::Send(ok("x"))
        })
    };
    let client = client().pool(PoolConfig {
        max_idle_per_host: 2,
        ..PoolConfig::default()
    });
    let round = |client: &Client| {
        let workers: Vec<_> = (0..3)
            .map(|_| {
                let (client, url) = (client.clone(), server.url("/"));
                thread::spawn(move || client.get(&url).map(|r| r.text()))
            })
            .collect();
        for w in workers {
            assert_eq!(w.join().unwrap().unwrap(), "x");
        }
    };
    round(&client);
    assert_eq!(server.accepts(), 3);
    round(&client);
    assert_eq!(server.accepts(), 4);
}

#[test]
fn same_host_redirect_drains_body_and_reuses() {
    let server = Server::start(|r| {
        if r.head.starts_with("GET /old ") {
            Reply::Send(
                b"HTTP/1.1 301 Moved\r\nLocation: /new\r\nContent-Length: 9\r\n\r\ngo to new"
                    .to_vec(),
            )
        } else {
            Reply::Send(ok("new"))
        }
    });
    let client = client();
    let response = client.get(&server.url("/old")).unwrap();
    assert_eq!(response.text(), "new");
    assert_eq!(response.redirects.len(), 1);
    assert_eq!(server.accepts(), 1);
}

#[test]
fn large_redirect_body_closes_the_connection() {
    let server = Server::start(|r| {
        if r.head.starts_with("GET /old ") {
            let body = "x".repeat(100 * 1024);
            Reply::Send(
                format!(
                    "HTTP/1.1 302 Found\r\nLocation: /new\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .into_bytes(),
            )
        } else {
            Reply::Send(ok("new"))
        }
    });
    let client = client();
    assert_eq!(client.get(&server.url("/old")).unwrap().text(), "new");
    assert_eq!(server.accepts(), 2);
}

#[test]
fn cross_host_redirect_does_not_reuse() {
    let target = Server::start(|_| Reply::Send(ok("there")));
    let location = target.url("/there");
    let origin = Server::start(move |_| {
        Reply::Send(
            format!("HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\n\r\n")
                .into_bytes(),
        )
    });
    let client = client();
    assert_eq!(client.get(&origin.url("/")).unwrap().text(), "there");
    assert_eq!(origin.accepts(), 1);
    assert_eq!(target.accepts(), 1);
    assert_eq!(target.seen().len(), 1);
    // Both connections went back to the pool under their own keys.
    assert_eq!(client.get(&target.url("/")).unwrap().text(), "there");
    assert_eq!(target.accepts(), 1);
    assert_eq!(origin.seen().len(), 1);
}

#[test]
fn head_requests_reuse() {
    let server =
        Server::start(|_| Reply::Send(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n".to_vec()));
    let client = client();
    for _ in 0..2 {
        let url = patina_url::Url::parse(&server.url("/")).unwrap();
        let response = client
            .send(patina_net::Request::new(patina_net::Method::Head, url))
            .unwrap();
        assert!(response.body.is_empty());
    }
    assert_eq!(server.accepts(), 1);
}
