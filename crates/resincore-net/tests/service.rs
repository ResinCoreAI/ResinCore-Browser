//! `NetService` end to end against servers on loopback (phase-3 design §4.5, §11). No test
//! touches the internet.
//!
//! `tests/data/selfsigned-{cert,key}.der` is a throwaway P-256 certificate for `localhost` /
//! `127.0.0.1` made for these tests with `openssl req -x509` (not trusted by anything).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use resincore_ipc::codec::{BoundedString, BoundedVec};
use resincore_ipc::net::{Credentials, DataKind, Destination, FromNet, NetError, NetMethod, ToNet};
use resincore_ipc::renderer::Bytes;
use resincore_ipc::types::ReqId;
use resincore_net::hsts::HstsEntry;
use resincore_net::{FetchRequest, MemoryStore, NetConfig, NetRefused, NetService};
use resincore_url::{Site, Url};

/// One request as the server saw it.
#[derive(Clone, Debug)]
struct Seen {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

type Handler = dyn Fn(&Seen) -> Vec<u8> + Send + Sync;

/// A one-request-per-connection HTTP server (every reply closes). A TLS ClientHello gets a
/// plaintext `400` and a close, like a plain HTTP server that is asked for HTTPS.
struct Server {
    port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
    tls_hellos: Arc<AtomicUsize>,
    max_in_flight: Arc<AtomicUsize>,
}

impl Server {
    fn start(
        delay: Duration,
        handler: impl Fn(&Seen) -> Vec<u8> + Send + Sync + 'static,
    ) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let tls_hellos = Arc::new(AtomicUsize::new(0));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let handler: Arc<Handler> = Arc::new(handler);
        {
            let (seen, tls_hellos, in_flight, max_in_flight) = (
                seen.clone(),
                tls_hellos.clone(),
                in_flight.clone(),
                max_in_flight.clone(),
            );
            thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { continue };
                    let (seen, tls, inf, maxf, handler) = (
                        seen.clone(),
                        tls_hellos.clone(),
                        in_flight.clone(),
                        max_in_flight.clone(),
                        handler.clone(),
                    );
                    thread::spawn(move || {
                        serve(stream, delay, &seen, &tls, (&inf, &maxf), &*handler);
                    });
                }
            });
        }
        Server {
            port,
            seen,
            tls_hellos,
            max_in_flight,
        }
    }

    fn url(&self, host: &str, path: &str) -> Url {
        Url::parse(&format!("http://{host}:{}{path}", self.port)).unwrap()
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

fn serve(
    mut stream: TcpStream,
    delay: Duration,
    seen: &Mutex<Vec<Seen>>,
    tls: &AtomicUsize,
    counters: (&AtomicUsize, &AtomicUsize),
    handler: &Handler,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        let Ok(n) = stream.read(&mut chunk) else {
            return;
        };
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.first() == Some(&0x16) {
            tls.fetch_add(1, Ordering::SeqCst);
            let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n");
            return;
        }
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split(' ');
    let method = first.next().unwrap_or("").to_owned();
    let path = first.next().unwrap_or("").to_owned();
    let mut headers = HashMap::new();
    for l in lines {
        if let Some((n, v)) = l.split_once(':') {
            headers.insert(n.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = buf[head_end..].to_vec();
    while body.len() < len {
        let Ok(n) = stream.read(&mut chunk) else {
            return;
        };
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    let req = Seen {
        method,
        path,
        headers,
        body,
    };
    seen.lock().unwrap().push(req.clone());
    // In flight from the request's arrival until just before the reply.
    let n = counters.0.fetch_add(1, Ordering::SeqCst) + 1;
    counters.1.fetch_max(n, Ordering::SeqCst);
    thread::sleep(delay);
    counters.0.fetch_sub(1, Ordering::SeqCst);
    let _ = stream.write_all(&handler(&req));
}

fn reply(status: &str, headers: &[&str], body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for h in headers {
        out.push_str(h);
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    let mut out = out.into_bytes();
    out.extend_from_slice(body);
    out
}

fn config() -> NetConfig {
    NetConfig {
        timeout: Duration::from_secs(10),
        https_first: false,
        ..NetConfig::default()
    }
}

fn service(config: NetConfig, store: &MemoryStore) -> NetService {
    NetService::new(config, Box::new(store.clone()), None)
}

/// The final result of a request: response (status, url, headers, body) or failure.
#[derive(Debug)]
enum Outcome {
    Ok {
        status: u16,
        url: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
        orb_blocked: bool,
        progress: Vec<(u64, Option<u64>)>,
        /// `SiteCookies` before the response (documents only).
        site_cookies: Option<bool>,
    },
    Failed(NetError),
}

impl Outcome {
    fn body(&self) -> &[u8] {
        match self {
            Outcome::Ok { body, .. } => body,
            Outcome::Failed(e) => panic!("failed: {e:?}"),
        }
    }
    fn status(&self) -> u16 {
        match self {
            Outcome::Ok { status, .. } => *status,
            Outcome::Failed(e) => panic!("failed: {e:?}"),
        }
    }
    fn url(&self) -> &str {
        match self {
            Outcome::Ok { url, .. } => url,
            Outcome::Failed(e) => panic!("failed: {e:?}"),
        }
    }
}

/// Collect events until every id in `ids` finished.
fn wait_all(svc: &NetService, ids: &[ReqId]) -> HashMap<ReqId, Outcome> {
    let mut bodies: HashMap<u32, ReqId> = HashMap::new();
    let mut partial: HashMap<ReqId, Outcome> = HashMap::new();
    let mut done: HashMap<ReqId, Outcome> = HashMap::new();
    let mut cookies: HashMap<ReqId, bool> = HashMap::new();
    while done.len() < ids.len() {
        let ev = svc
            .events()
            .recv_timeout(Duration::from_secs(30))
            .expect("event timeout");
        match ev {
            FromNet::Response {
                req,
                url,
                status,
                headers,
                body,
                orb_blocked,
            } => {
                bodies.insert(body.0, req);
                let site_cookies = cookies.remove(&req);
                partial.insert(
                    req,
                    Outcome::Ok {
                        status,
                        url: url.into_string(),
                        headers: headers
                            .into_vec()
                            .into_iter()
                            .map(|(n, v)| (n.into_string(), v.into_string()))
                            .collect(),
                        body: Vec::new(),
                        orb_blocked,
                        progress: Vec::new(),
                        site_cookies,
                    },
                );
            }
            FromNet::BodyChunk { body, bytes } => {
                let req = bodies[&body.0];
                if let (Some(Outcome::Ok { body, .. }), Bytes::Inline(b)) =
                    (partial.get_mut(&req), bytes)
                {
                    body.extend_from_slice(b.as_slice());
                }
            }
            FromNet::DownloadProgress {
                req,
                received,
                total,
            } => {
                if let Some(Outcome::Ok { progress, .. }) = partial.get_mut(&req) {
                    progress.push((received, total));
                }
            }
            FromNet::BodyEnd { body } => {
                let req = bodies[&body.0];
                let o = partial.remove(&req).unwrap();
                assert!(done.insert(req, o).is_none(), "two results for {req:?}");
            }
            FromNet::Failed { req, error } => {
                assert!(
                    done.insert(req, Outcome::Failed(error)).is_none(),
                    "two results for {req:?}"
                );
            }
            // Sent by the network process's role after its lockdown, never by the service.
            FromNet::SandboxStatus(_) => panic!("the service reported a sandbox level"),
            FromNet::SiteCookies { req, has_cookies } => {
                assert!(
                    !partial.contains_key(&req) && !done.contains_key(&req),
                    "cookie state after the response of {req:?}"
                );
                assert!(
                    cookies.insert(req, has_cookies).is_none(),
                    "twice for {req:?}"
                );
            }
            FromNet::DocumentCookies { req, .. } => {
                assert!(
                    cookies.contains_key(&req) && !partial.contains_key(&req),
                    "document cookies of {req:?} out of order"
                );
            }
        }
    }
    done
}

fn fetch(svc: &NetService, req: FetchRequest) -> Outcome {
    let id = svc.submit(req).unwrap();
    wait_all(svc, &[id]).remove(&id).unwrap()
}

fn get(svc: &NetService, id: u32, url: &Url, dest: Destination) -> Outcome {
    fetch(svc, FetchRequest::new(ReqId(id), url.clone(), dest))
}

#[test]
fn cookies_round_trip_and_set_cookie_is_filtered() {
    let server = Server::start(Duration::ZERO, |r| match r.path.as_str() {
        "/set" => reply(
            "200 OK",
            &[
                "Set-Cookie: a=1; Max-Age=3600",
                "Set-Cookie: s=session",
                "Set-Cookie: bad=1; Domain=example.com",
            ],
            b"ok",
        ),
        _ => reply(
            "200 OK",
            &[],
            r.headers
                .get("cookie")
                .map_or("", String::as_str)
                .as_bytes(),
        ),
    });
    let store = MemoryStore::new();
    let svc = service(config(), &store);
    let set = get(
        &svc,
        1,
        &server.url("127.0.0.1", "/set"),
        Destination::Document,
    );
    let Outcome::Ok {
        headers,
        site_cookies,
        ..
    } = &set
    else {
        panic!()
    };
    // The site has cookies once this response stored them (design §16.5).
    assert_eq!(*site_cookies, Some(true));
    assert!(
        !headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("set-cookie"))
    );
    let echo = get(
        &svc,
        2,
        &server.url("127.0.0.1", "/echo"),
        Destination::Document,
    );
    assert_eq!(echo.body(), b"a=1; s=session");
    // Only the persistent cookie reached the store.
    let stored = store.cookies();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].name, "a");
    // A new service (next session) loads it; the session cookie is gone.
    drop(svc);
    let svc = service(config(), &store);
    let echo = get(
        &svc,
        3,
        &server.url("127.0.0.1", "/echo"),
        Destination::Document,
    );
    assert_eq!(echo.body(), b"a=1");
    // ClearData removes it, in the store too.
    svc.handle(ToNet::ClearData {
        kind: DataKind::Cookies,
        since: 0,
    })
    .unwrap();
    assert!(store.cookies().is_empty());
    let echo = get(
        &svc,
        4,
        &server.url("127.0.0.1", "/echo"),
        Destination::Document,
    );
    assert_eq!(echo.body(), b"");
    assert!(matches!(
        echo,
        Outcome::Ok {
            site_cookies: Some(false),
            ..
        }
    ));
    // Only documents are reported.
    let image = get(
        &svc,
        5,
        &server.url("127.0.0.1", "/echo"),
        Destination::Image,
    );
    assert!(matches!(
        image,
        Outcome::Ok {
            site_cookies: None,
            ..
        }
    ));
}

#[test]
fn redirect_hops_set_and_send_cookies() {
    let server = Server::start(Duration::ZERO, |r| match r.path.as_str() {
        "/start" => reply("302 Found", &["Location: /next", "Set-Cookie: hop=1"], b""),
        _ => reply(
            "200 OK",
            &[],
            r.headers
                .get("cookie")
                .map_or("", String::as_str)
                .as_bytes(),
        ),
    });
    let svc = service(config(), &MemoryStore::new());
    let out = get(
        &svc,
        1,
        &server.url("127.0.0.1", "/start"),
        Destination::Document,
    );
    assert_eq!(out.body(), b"hop=1");
    assert!(out.url().ends_with("/next"));
}

#[test]
fn samesite_and_partitioning_for_subresources() {
    let server = Server::start(Duration::ZERO, |r| match r.path.as_str() {
        "/set" => reply(
            "200 OK",
            &["Set-Cookie: lax=1", "Set-Cookie: strict=1; SameSite=Strict"],
            b"",
        ),
        _ => reply(
            "200 OK",
            &["Content-Type: text/css"],
            r.headers
                .get("cookie")
                .map_or("", String::as_str)
                .as_bytes(),
        ),
    });
    let svc = service(config(), &MemoryStore::new());
    get(
        &svc,
        1,
        &server.url("127.0.0.1", "/set"),
        Destination::Document,
    );
    let url = server.url("127.0.0.1", "/echo");
    // Same-site subresource: both.
    let mut req = FetchRequest::new(ReqId(2), url.clone(), Destination::Stylesheet);
    req.top_level_site = Site::parse("http://127.0.0.1");
    req.initiator_site = Site::parse("http://127.0.0.1");
    assert_eq!(fetch(&svc, req).body(), b"lax=1; strict=1");
    // Cross-site subresource (embedded in another top-level site): neither, and a cookie set
    // there lands in that partition only.
    let mut req = FetchRequest::new(ReqId(3), url.clone(), Destination::Stylesheet);
    req.top_level_site = Site::parse("http://other.test");
    req.initiator_site = Site::parse("http://other.test");
    assert_eq!(fetch(&svc, req).body(), b"");
    // Cross-site top-level navigation: Lax is sent, Strict is not.
    let mut req = FetchRequest::new(ReqId(4), url.clone(), Destination::Document);
    req.initiator_site = Site::parse("http://other.test");
    assert_eq!(fetch(&svc, req).body(), b"lax=1");
    // credentials: omit
    let mut req = FetchRequest::new(ReqId(5), url, Destination::Document);
    req.credentials = Credentials::Omit;
    assert_eq!(fetch(&svc, req).body(), b"");
}

#[test]
fn third_party_cookie_lands_in_partition() {
    let server = Server::start(Duration::ZERO, |r| match r.path.as_str() {
        "/set" => reply("200 OK", &["Set-Cookie: tp=1; SameSite=None; Secure"], b""),
        "/setlax" => reply("200 OK", &["Set-Cookie: tp2=1"], b""),
        _ => reply(
            "200 OK",
            &[],
            r.headers
                .get("cookie")
                .map_or("", String::as_str)
                .as_bytes(),
        ),
    });
    let svc = service(config(), &MemoryStore::new());
    // From a cross-site subresource over http: SameSite=None needs Secure, Secure needs
    // https → refused. A default (Lax) cookie from a cross-site subresource is refused too.
    for (id, path) in [(1, "/set"), (2, "/setlax")] {
        let mut req =
            FetchRequest::new(ReqId(id), server.url("127.0.0.1", path), Destination::Image);
        req.top_level_site = Site::parse("http://a.test");
        fetch(&svc, req);
    }
    let echo = get(
        &svc,
        3,
        &server.url("127.0.0.1", "/echo"),
        Destination::Document,
    );
    assert_eq!(echo.body(), b"");
}

#[test]
fn cache_fresh_stale_304_vary_and_no_store() {
    let server = Server::start(Duration::ZERO, |r| match r.path.as_str() {
        "/fresh" => reply("200 OK", &["Cache-Control: max-age=600"], b"fresh"),
        "/etag" => {
            if r.headers.get("if-none-match").map(String::as_str) == Some("\"v1\"") {
                reply(
                    "304 Not Modified",
                    &["ETag: \"v1\"", "X-Seen: revalidated"],
                    b"",
                )
            } else {
                reply(
                    "200 OK",
                    &["ETag: \"v1\"", "Cache-Control: no-cache"],
                    b"etag-body",
                )
            }
        }
        "/vary" => {
            let lang = r
                .headers
                .get("accept-language")
                .cloned()
                .unwrap_or_default();
            reply(
                "200 OK",
                &["Cache-Control: max-age=600", "Vary: Accept-Language"],
                lang.as_bytes(),
            )
        }
        "/nostore" => reply("200 OK", &["Cache-Control: no-store, max-age=600"], b"ns"),
        "/expired" => reply(
            "200 OK",
            &["Expires: Thu, 01 Jan 1970 00:00:00 GMT"],
            b"old",
        ),
        _ => reply("404 Not Found", &[], b""),
    });
    let svc = service(config(), &MemoryStore::new());
    let count = |p: &str| server.seen().iter().filter(|s| s.path == p).count();

    // Fresh: second request never reaches the server.
    for id in 1..=2 {
        assert_eq!(
            get(
                &svc,
                id,
                &server.url("127.0.0.1", "/fresh"),
                Destination::Image
            )
            .body(),
            b"fresh"
        );
    }
    assert_eq!(count("/fresh"), 1);

    // no-cache + ETag: stored, revalidated each time; 304 serves the stored body.
    assert_eq!(
        get(
            &svc,
            3,
            &server.url("127.0.0.1", "/etag"),
            Destination::Stylesheet
        )
        .body(),
        b"etag-body"
    );
    let again = get(
        &svc,
        4,
        &server.url("127.0.0.1", "/etag"),
        Destination::Stylesheet,
    );
    assert_eq!(again.status(), 200);
    assert_eq!(again.body(), b"etag-body");
    let Outcome::Ok { headers, .. } = &again else {
        panic!()
    };
    assert!(
        headers
            .iter()
            .any(|(n, v)| n == "X-Seen" && v == "revalidated")
    );
    let etag_reqs: Vec<Seen> = server
        .seen()
        .into_iter()
        .filter(|s| s.path == "/etag")
        .collect();
    assert_eq!(etag_reqs.len(), 2);
    assert_eq!(
        etag_reqs[1]
            .headers
            .get("if-none-match")
            .map(String::as_str),
        Some("\"v1\"")
    );

    // Vary: a different Accept-Language misses, the same one hits.
    let vary = |id, lang: &str| {
        let mut req = FetchRequest::new(
            ReqId(id),
            server.url("127.0.0.1", "/vary"),
            Destination::Image,
        );
        req.headers.push("Accept-Language", lang).unwrap();
        fetch(&svc, req)
    };
    assert_eq!(vary(5, "th").body(), b"th");
    assert_eq!(vary(6, "en").body(), b"en");
    assert_eq!(vary(7, "en").body(), b"en");
    assert_eq!(count("/vary"), 2);

    // no-store and an already expired response: never served from the cache.
    for id in 8..=9 {
        get(
            &svc,
            id,
            &server.url("127.0.0.1", "/nostore"),
            Destination::Image,
        );
        get(
            &svc,
            id + 10,
            &server.url("127.0.0.1", "/expired"),
            Destination::Image,
        );
    }
    assert_eq!(count("/nostore"), 2);
    assert_eq!(count("/expired"), 2);

    // ClearData empties the cache.
    svc.clear_data(DataKind::Cache, 0);
    get(
        &svc,
        30,
        &server.url("127.0.0.1", "/fresh"),
        Destination::Image,
    );
    assert_eq!(count("/fresh"), 2);
}

#[test]
fn cache_is_partitioned_by_top_level_site_and_persists() {
    let server = Server::start(Duration::ZERO, |_| {
        reply("200 OK", &["Cache-Control: max-age=600"], b"x")
    });
    let dir = std::env::temp_dir().join(format!("resincore-net-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let url = server.url("127.0.0.1", "/img");
    let sub = |id, top: &str| {
        let mut r = FetchRequest::new(ReqId(id), url.clone(), Destination::Image);
        r.top_level_site = Site::parse(top);
        r
    };
    {
        let svc = NetService::new(config(), Box::new(MemoryStore::new()), Some(dir.clone()));
        fetch(&svc, sub(1, "https://a.test"));
        fetch(&svc, sub(2, "https://a.test"));
        assert_eq!(server.seen().len(), 1);
        fetch(&svc, sub(3, "https://b.test"));
        assert_eq!(server.seen().len(), 2);
    }
    // A new service on the same directory still has both entries.
    let svc = NetService::new(config(), Box::new(MemoryStore::new()), Some(dir.clone()));
    fetch(&svc, sub(4, "https://a.test"));
    fetch(&svc, sub(5, "https://b.test"));
    assert_eq!(server.seen().len(), 2);
    drop(svc);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn orb_blocks_html_requested_as_image() {
    let server = Server::start(Duration::ZERO, |r| match r.path.as_str() {
        "/secret.html" => reply(
            "200 OK",
            &["Content-Type: text/html"],
            b"<!DOCTYPE html><p>secret",
        ),
        _ => reply(
            "200 OK",
            &["Content-Type: image/png"],
            b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR",
        ),
    });
    let svc = service(config(), &MemoryStore::new());
    let html = get(
        &svc,
        1,
        &server.url("127.0.0.1", "/secret.html"),
        Destination::Image,
    );
    let Outcome::Ok {
        body, orb_blocked, ..
    } = &html
    else {
        panic!("{html:?}")
    };
    assert!(*orb_blocked);
    assert!(body.is_empty());
    let png = get(
        &svc,
        2,
        &server.url("127.0.0.1", "/a.png"),
        Destination::Image,
    );
    let Outcome::Ok {
        body, orb_blocked, ..
    } = &png
    else {
        panic!()
    };
    assert!(!*orb_blocked);
    assert!(body.starts_with(b"\x89PNG"));
    // The same HTML as a document is delivered.
    let doc = get(
        &svc,
        3,
        &server.url("127.0.0.1", "/secret.html"),
        Destination::Document,
    );
    assert_eq!(doc.body(), b"<!DOCTYPE html><p>secret");
}

#[test]
fn https_first_falls_back_to_http() {
    let server = Server::start(Duration::ZERO, |_| reply("200 OK", &[], b"plain"));
    let cfg = NetConfig {
        https_first: true,
        ..config()
    };
    let svc = service(cfg, &MemoryStore::new());
    let url = server.url("127.0.0.1", "/");
    let out = get(&svc, 1, &url, Destination::Document);
    assert_eq!(out.body(), b"plain");
    assert!(out.url().starts_with("http://"), "{}", out.url());
    assert_eq!(server.tls_hellos.load(Ordering::SeqCst), 1);
    // The host is remembered for the session: no second upgrade attempt.
    get(&svc, 2, &url, Destination::Document);
    assert_eq!(server.tls_hellos.load(Ordering::SeqCst), 1);
    // Subresources are never upgraded by HTTPS-first.
    let svc2 = service(
        NetConfig {
            https_first: true,
            ..config()
        },
        &MemoryStore::new(),
    );
    get(&svc2, 3, &url, Destination::Image);
    assert_eq!(server.tls_hellos.load(Ordering::SeqCst), 1);
}

#[test]
fn hsts_host_is_upgraded_without_fallback() {
    let server = Server::start(Duration::ZERO, |_| reply("200 OK", &[], b"plain"));
    let store = MemoryStore::new();
    store.add_hsts(HstsEntry {
        host: "localhost".into(),
        include_subdomains: false,
        created: 0,
        expires: u64::MAX,
    });
    let svc = service(
        NetConfig {
            https_first: true,
            ..config()
        },
        &store,
    );
    assert!(svc.is_hsts_host("localhost"));
    let out = get(&svc, 1, &server.url("localhost", "/"), Destination::Image);
    // The plaintext reply is a TLS error; some systems may see the close as a reset.
    assert!(
        matches!(out, Outcome::Failed(NetError::Tls | NetError::Connect)),
        "{out:?}"
    );
    let out = get(
        &svc,
        2,
        &server.url("localhost", "/"),
        Destination::Document,
    );
    // The plaintext reply is a TLS error; some systems may see the close as a reset.
    assert!(
        matches!(out, Outcome::Failed(NetError::Tls | NetError::Connect)),
        "{out:?}"
    );
    assert!(server.seen().is_empty());
    // Clearing HSTS data removes the entry from the store and the service.
    svc.clear_data(DataKind::Hsts, 0);
    assert!(store.hsts().is_empty());
    assert!(!svc.is_hsts_host("localhost"));
}

/// A TLS server with the self-signed test certificate.
fn tls_server() -> u16 {
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    let cert = CertificateDer::from(include_bytes!("data/selfsigned-cert.der").to_vec());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
        include_bytes!("data/selfsigned-key.der").to_vec(),
    ));
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = Arc::new(
        rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .unwrap(),
    );
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let config = config.clone();
            thread::spawn(move || {
                let Ok(mut conn) = rustls::ServerConnection::new(config) else {
                    return;
                };
                let mut tls = rustls::Stream::new(&mut conn, &mut stream);
                let mut buf = [0u8; 1024];
                if tls.read(&mut buf).is_ok() {
                    let _ = tls.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    );
                }
            });
        }
    });
    port
}

#[test]
fn certificate_errors_are_reported() {
    let port = tls_server();
    let svc = service(config(), &MemoryStore::new());
    let url = Url::parse(&format!("https://localhost:{port}/")).unwrap();
    let out = get(&svc, 1, &url, Destination::Document);
    assert!(
        matches!(out, Outcome::Failed(NetError::Certificate)),
        "{out:?}"
    );
}

#[test]
fn post_body_reaches_the_server_and_303_becomes_get() {
    let server = Server::start(Duration::ZERO, |r| {
        match (r.method.as_str(), r.path.as_str()) {
            ("POST", "/submit") => {
                assert_eq!(
                    r.headers.get("content-type").map(String::as_str),
                    Some("application/x-www-form-urlencoded")
                );
                if r.body == b"q=%E0%B8%81" {
                    reply("303 See Other", &["Location: /done"], b"")
                } else {
                    reply("400 Bad Request", &[], b"")
                }
            }
            (m, p) => reply("200 OK", &[], format!("{m} {p}").as_bytes()),
        }
    });
    let svc = service(config(), &MemoryStore::new());
    let msg = ToNet::Fetch {
        req: ReqId(1),
        url: BoundedString::new(server.url("127.0.0.1", "/submit").as_str()).unwrap(),
        method: NetMethod::Post,
        headers: BoundedVec::new(vec![(
            BoundedString::new("Content-Type").unwrap(),
            BoundedString::new("application/x-www-form-urlencoded").unwrap(),
        )])
        .unwrap(),
        body: Some(BoundedVec::new(b"q=%E0%B8%81".to_vec()).unwrap()),
        destination: Destination::Document,
        top_level_site: BoundedString::new("").unwrap(),
        initiator_site: None,
        credentials: Credentials::Include,
    };
    svc.handle(msg).unwrap();
    let out = wait_all(&svc, &[ReqId(1)]).remove(&ReqId(1)).unwrap();
    assert_eq!(out.body(), b"GET /done");
}

#[test]
fn hostile_requests_are_refused() {
    let svc = service(config(), &MemoryStore::new());
    let fetch_msg = |url: &str, headers: Vec<(&str, &str)>| ToNet::Fetch {
        req: ReqId(9),
        url: BoundedString::new(url).unwrap(),
        method: NetMethod::Get,
        headers: BoundedVec::new(
            headers
                .into_iter()
                .map(|(n, v)| {
                    (
                        BoundedString::new(n).unwrap(),
                        BoundedString::new(v).unwrap(),
                    )
                })
                .collect(),
        )
        .unwrap(),
        body: None,
        destination: Destination::Image,
        top_level_site: BoundedString::new("").unwrap(),
        initiator_site: None,
        credentials: Credentials::Include,
    };
    assert_eq!(
        svc.handle(fetch_msg("not a url", vec![])),
        Err(NetRefused::BadUrl)
    );
    assert_eq!(
        svc.handle(fetch_msg("file:///etc/passwd", vec![])),
        Err(NetRefused::BadScheme)
    );
    assert_eq!(
        svc.handle(fetch_msg("data:text/plain,x", vec![])),
        Err(NetRefused::BadScheme)
    );
    assert_eq!(
        svc.handle(fetch_msg("http://127.0.0.1:1/", vec![("Cookie", "a=b")])),
        Err(NetRefused::ForbiddenHeader)
    );
    assert_eq!(
        svc.handle(fetch_msg("http://127.0.0.1:1/", vec![("Bad Name", "x")])),
        Err(NetRefused::BadHeader)
    );
    let mut with_body = FetchRequest::new(
        ReqId(10),
        Url::parse("http://127.0.0.1:1/").unwrap(),
        Destination::Image,
    );
    with_body.body = Some(vec![1]);
    assert_eq!(svc.submit(with_body), Err(NetRefused::BadBody));
}

#[test]
fn per_host_limit_and_priority() {
    let server = Server::start(Duration::from_millis(150), |r| {
        reply("200 OK", &[], r.path.as_bytes())
    });
    let svc = service(config(), &MemoryStore::new());
    let ids: Vec<ReqId> = (0..12)
        .map(|i| {
            svc.submit(FetchRequest::new(
                ReqId(i),
                server.url("127.0.0.1", &format!("/{i}")),
                Destination::Image,
            ))
            .unwrap()
        })
        .collect();
    let out = wait_all(&svc, &ids);
    assert!(out.values().all(|o| o.status() == 200));
    let max = server.max_in_flight.load(Ordering::SeqCst);
    assert!(max <= 6, "max in flight {max}");
    assert!(max >= 2, "requests did not overlap ({max})");
}

#[test]
fn idle_worker_does_not_serialize_a_burst() {
    let server = Server::start(Duration::from_millis(200), |r| {
        reply("200 OK", &[], r.path.as_bytes())
    });
    let svc = service(config(), &MemoryStore::new());
    // Warm up: one worker exists and goes idle.
    get(
        &svc,
        100,
        &server.url("127.0.0.1", "/warm"),
        Destination::Image,
    );
    let ids: Vec<ReqId> = (0..6)
        .map(|i| {
            svc.submit(FetchRequest::new(
                ReqId(i),
                server.url("127.0.0.1", &format!("/{i}")),
                Destination::Image,
            ))
            .unwrap()
        })
        .collect();
    wait_all(&svc, &ids);
    let max = server.max_in_flight.load(Ordering::SeqCst);
    assert!(max >= 3, "burst ran with at most {max} at a time");
}

#[test]
fn origins_are_accepted_as_sites() {
    let msg = ToNet::Fetch {
        req: ReqId(1),
        url: BoundedString::new("https://cdn.example.com/a.png").unwrap(),
        method: NetMethod::Get,
        headers: BoundedVec::default(),
        body: None,
        destination: Destination::Image,
        top_level_site: BoundedString::new("https://www.example.com").unwrap(),
        initiator_site: Some(BoundedString::new("https://example.com:8443").unwrap()),
        credentials: Credentials::Include,
    };
    let req = FetchRequest::from_ipc(msg).unwrap().unwrap();
    assert_eq!(req.top_level_site, Site::parse("https://example.com"));
    assert_eq!(req.initiator_site, Site::parse("https://example.com"));
}

#[test]
fn queued_documents_go_before_images() {
    let server = Server::start(Duration::from_millis(100), |r| {
        reply("200 OK", &[], r.path.as_bytes())
    });
    let cfg = NetConfig {
        max_total: 1,
        ..config()
    };
    let svc = service(cfg, &MemoryStore::new());
    let mut ids = Vec::new();
    // The first image occupies the only worker; the rest wait in the queue.
    for i in 0..3 {
        if i == 1 {
            // Wait until the worker is busy with the first image.
            while server.seen().is_empty() {
                thread::sleep(Duration::from_millis(5));
            }
        }
        ids.push(
            svc.submit(FetchRequest::new(
                ReqId(i),
                server.url("127.0.0.1", &format!("/img{i}")),
                Destination::Image,
            ))
            .unwrap(),
        );
    }
    ids.push(
        svc.submit(FetchRequest::new(
            ReqId(9),
            server.url("127.0.0.1", "/doc"),
            Destination::Document,
        ))
        .unwrap(),
    );
    wait_all(&svc, &ids);
    let order: Vec<String> = server.seen().into_iter().map(|s| s.path).collect();
    assert_eq!(order.first().map(String::as_str), Some("/img0"));
    assert_eq!(order.get(1).map(String::as_str), Some("/doc"), "{order:?}");
}

#[test]
fn cancel_reports_once_and_suppresses_late_events() {
    let server = Server::start(Duration::from_millis(400), |_| {
        reply("200 OK", &[], b"late")
    });
    let svc = service(config(), &MemoryStore::new());
    let id = svc
        .submit(FetchRequest::new(
            ReqId(1),
            server.url("127.0.0.1", "/"),
            Destination::Image,
        ))
        .unwrap();
    thread::sleep(Duration::from_millis(100));
    svc.cancel(id);
    let first = svc.events().recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(
        first,
        FromNet::Failed {
            req: id,
            error: NetError::Cancelled
        }
    );
    // Nothing else arrives for it, even after the server answers.
    assert!(
        svc.events()
            .recv_timeout(Duration::from_millis(800))
            .is_err()
    );
    // The id may be reused once finished.
    assert!(
        svc.submit(FetchRequest::new(
            ReqId(1),
            server.url("127.0.0.1", "/"),
            Destination::Image
        ))
        .is_ok()
    );
    assert_eq!(
        svc.submit(FetchRequest::new(
            ReqId(1),
            server.url("127.0.0.1", "/"),
            Destination::Image
        )),
        Err(NetRefused::DuplicateId)
    );
}

#[test]
fn downloads_report_progress_and_large_bodies_are_chunked() {
    let big = vec![b'z'; 150_000];
    let body = big.clone();
    let server = Server::start(Duration::ZERO, move |_| {
        reply(
            "200 OK",
            &["Content-Disposition: attachment; filename=\"a.bin\""],
            &body,
        )
    });
    let svc = service(config(), &MemoryStore::new());
    let out = get(
        &svc,
        1,
        &server.url("127.0.0.1", "/f"),
        Destination::Download,
    );
    let Outcome::Ok {
        body,
        progress,
        headers,
        ..
    } = &out
    else {
        panic!()
    };
    assert_eq!(body, &big);
    assert_eq!(progress.len(), 3); // 64 KiB + 64 KiB + rest
    assert_eq!(progress.last(), Some(&(150_000, Some(150_000))));
    assert!(headers.iter().any(|(n, _)| n == "Content-Disposition"));
}

#[test]
fn connection_failures_map_to_errors() {
    // A port nothing listens on.
    let port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let svc = service(config(), &MemoryStore::new());
    let out = get(
        &svc,
        1,
        &Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap(),
        Destination::Image,
    );
    assert!(matches!(out, Outcome::Failed(NetError::Connect)), "{out:?}");
}
