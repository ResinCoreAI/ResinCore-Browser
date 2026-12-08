//! [`Client`](crate::Client) end to end over TLS on loopback: ALPN `h2`
//! with multiplexing and flow control, fallback to HTTP/1.1, and
//! `HTTP_1_1_REQUIRED`. The server side is written with the same frame
//! codec and HPACK.
//!
//! `tests/data/test-{ca-cert,leaf-cert,leaf-key}.der` are a throwaway P-256
//! CA and a `localhost` server certificate it signed, made for these tests
//! with `openssl req -x509` / `openssl x509 -req` (not trusted by anything
//! but these tests, and only on their own threads).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{RootCertStore, ServerConfig, ServerConnection, StreamOwned};

use super::frame::{self, ErrorCode, Frame};
use super::hpack::{Decoder, DecoderLimits, Encoder};
use crate::{Client, Method, Request};

const CA: &[u8] = include_bytes!("../../tests/data/test-ca-cert.der");
const CERT: &[u8] = include_bytes!("../../tests/data/test-leaf-cert.der");
const KEY: &[u8] = include_bytes!("../../tests/data/test-leaf-key.der");

fn trust_test_cert() {
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from(CA.to_vec())).unwrap();
    crate::conn::test_roots::set(Some(roots));
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Serve,
    /// Answer every HTTP/2 stream with `RST_STREAM(HTTP_1_1_REQUIRED)`.
    Http11Required,
}

struct TestServer {
    port: u16,
    accepts: Arc<AtomicUsize>,
    h1: Arc<AtomicUsize>,
}

fn server(alpn: &[&[u8]], mode: Mode) -> TestServer {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(CERT.to_vec())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(KEY.to_vec())),
        )
        .unwrap();
    config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    let config = Arc::new(config);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let accepts = Arc::new(AtomicUsize::new(0));
    let h1 = Arc::new(AtomicUsize::new(0));
    {
        let (accepts, h1) = (accepts.clone(), h1.clone());
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                accepts.fetch_add(1, Ordering::SeqCst);
                let (config, h1) = (config.clone(), h1.clone());
                thread::spawn(move || {
                    let mut tls = StreamOwned::new(ServerConnection::new(config).unwrap(), stream);
                    while tls.conn.is_handshaking() {
                        if tls.conn.complete_io(&mut tls.sock).is_err() {
                            return;
                        }
                    }
                    if tls.conn.alpn_protocol() == Some(b"h2") {
                        let _ = serve_h2(&mut tls, mode);
                    } else {
                        h1.fetch_add(1, Ordering::SeqCst);
                        serve_h1(&mut tls);
                    }
                });
            }
        });
    }
    TestServer { port, accepts, h1 }
}

type Tls = StreamOwned<ServerConnection, TcpStream>;

fn serve_h1(tls: &mut Tls) {
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if tls.read(&mut b).unwrap_or(0) == 0 {
            return;
        }
        head.push(b[0]);
    }
    let line = String::from_utf8_lossy(&head);
    let path = line.split(' ').nth(1).unwrap_or("").to_owned();
    let body = format!("h1:{path}");
    let _ = write!(
        tls,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = tls.flush();
}

fn body_for(path: &str, method: &str, received: usize) -> Vec<u8> {
    match path {
        "/big" => vec![b'x'; 900_000],
        _ => format!("h2:{method} {path} {received}").into_bytes(),
    }
}

fn serve_h2(tls: &mut Tls, mode: Mode) -> std::io::Result<()> {
    let mut preface = [0u8; 24];
    tls.read_exact(&mut preface)?;
    assert_eq!(&preface[..], super::PREFACE);
    let mut out = Vec::new();
    frame::write_settings(
        &mut out,
        false,
        &[(frame::setting::MAX_CONCURRENT_STREAMS, 50)],
    );
    tls.write_all(&out)?;
    let mut decoder = Decoder::new(DecoderLimits::default());
    let mut requests: HashMap<u32, (String, String, usize)> = HashMap::new();
    let mut buf = Vec::new();
    let mut tmp = [0u8; 16384];
    loop {
        let n = tls.read(&mut tmp)?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        let mut out = Vec::new();
        let mut pos = 0;
        while let Some((f, used)) =
            frame::decode(&buf[pos..], 16_384).expect("client frames are valid")
        {
            pos += used;
            let mut finished = None;
            match f {
                Frame::Settings { ack: false, .. } => frame::write_settings(&mut out, true, &[]),
                Frame::Headers {
                    stream_id,
                    end_stream,
                    end_headers,
                    fragment,
                    ..
                } => {
                    assert!(end_headers);
                    let mut fields = Vec::new();
                    decoder.decode(fragment, &mut fields).unwrap();
                    let get = |n: &str| {
                        fields
                            .iter()
                            .find(|(k, _)| k == n.as_bytes())
                            .map(|(_, v)| String::from_utf8(v.clone()).unwrap())
                            .unwrap_or_default()
                    };
                    assert_eq!(get(":scheme"), "https");
                    assert!(get(":authority").starts_with("localhost:"));
                    requests.insert(stream_id, (get(":method"), get(":path"), 0));
                    if end_stream {
                        finished = Some(stream_id);
                    }
                }
                Frame::Data {
                    stream_id,
                    end_stream,
                    data,
                    ..
                } => {
                    requests.get_mut(&stream_id).unwrap().2 += data.len();
                    if !data.is_empty() {
                        let n = data.len() as u32;
                        frame::write_window_update(&mut out, 0, n);
                        if !end_stream {
                            frame::write_window_update(&mut out, stream_id, n);
                        }
                    }
                    if end_stream {
                        finished = Some(stream_id);
                    }
                }
                Frame::GoAway { .. } => return Ok(()),
                _ => {}
            }
            if let Some(id) = finished {
                let (method, path, received) = requests.remove(&id).unwrap();
                if mode == Mode::Http11Required {
                    frame::write_rst_stream(&mut out, id, ErrorCode::HTTP_1_1_REQUIRED);
                    continue;
                }
                let body = body_for(&path, &method, received);
                let len = body.len().to_string();
                let block = Encoder.encode([(":status", "200"), ("content-length", len.as_str())]);
                frame::write_headers(&mut out, id, &block, false, 16_384);
                let mut chunks = body.chunks(16_384).peekable();
                while let Some(c) = chunks.next() {
                    frame::write_data(&mut out, id, c, chunks.peek().is_none());
                }
            }
        }
        buf.drain(..pos);
        tls.write_all(&out)?;
        tls.flush()?;
    }
}

#[test]
fn alpn_h2_get_post_and_reuse() {
    trust_test_cert();
    let s = server(&[b"h2", b"http/1.1"], Mode::Serve);
    let client = Client::new();
    let url = format!("https://localhost:{}/a?b=c", s.port);
    let r = client.get(&url).unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(r.text(), "h2:GET /a?b=c 0");
    let post = Request::new(Method::Post, crate::Url::parse(&url).unwrap()).body(vec![1; 70_000]);
    let r = client.send(post).unwrap();
    assert_eq!(
        r.text(),
        "h2:POST /a?b=c 70000",
        "body larger than the default window"
    );
    for _ in 0..12 {
        let r = client
            .get(&format!("https://localhost:{}/big", s.port))
            .unwrap();
        assert_eq!(r.body.len(), 900_000);
    }
    assert_eq!(
        s.accepts.load(Ordering::SeqCst),
        1,
        "one connection for everything"
    );
    assert_eq!(s.h1.load(Ordering::SeqCst), 0);
}

#[test]
fn concurrent_requests_share_one_connection() {
    trust_test_cert();
    let s = server(&[b"h2"], Mode::Serve);
    let client = Client::new();
    let port = s.port;
    let workers: Vec<_> = (0..8)
        .map(|w| {
            let client = client.clone();
            thread::spawn(move || {
                trust_test_cert();
                for i in 0..5 {
                    let r = client
                        .get(&format!("https://localhost:{port}/w{w}/{i}"))
                        .unwrap();
                    assert_eq!(r.text(), format!("h2:GET /w{w}/{i} 0"));
                }
            })
        })
        .collect();
    for w in workers {
        w.join().unwrap();
    }
    assert_eq!(s.accepts.load(Ordering::SeqCst), 1);
}

#[test]
fn falls_back_to_http1_without_h2_alpn() {
    trust_test_cert();
    for alpn in [&[&b"http/1.1"[..]][..], &[]] {
        let s = server(alpn, Mode::Serve);
        let client = Client::new();
        let r = client
            .get(&format!("https://localhost:{}/x", s.port))
            .unwrap();
        assert_eq!(r.text(), "h1:/x");
        // The origin is remembered as HTTP/1.1.
        let r = client
            .get(&format!("https://localhost:{}/y", s.port))
            .unwrap();
        assert_eq!(r.text(), "h1:/y");
        assert_eq!(s.h1.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn http2_can_be_disabled() {
    trust_test_cert();
    let s = server(&[b"h2", b"http/1.1"], Mode::Serve);
    let client = Client::new().http2(false);
    let r = client
        .get(&format!("https://localhost:{}/z", s.port))
        .unwrap();
    assert_eq!(r.text(), "h1:/z");
}

#[test]
fn http_1_1_required_retries_over_http1() {
    trust_test_cert();
    let s = server(&[b"h2", b"http/1.1"], Mode::Http11Required);
    let client = Client::new();
    let r = client
        .get(&format!("https://localhost:{}/old", s.port))
        .unwrap();
    assert_eq!(r.text(), "h1:/old");
    let r = client
        .get(&format!("https://localhost:{}/again", s.port))
        .unwrap();
    assert_eq!(r.text(), "h1:/again");
    assert_eq!(s.h1.load(Ordering::SeqCst), 2);
}

#[test]
fn no_pool_client_uses_a_connection_per_request() {
    trust_test_cert();
    let s = server(&[b"h2"], Mode::Serve);
    let client = Client::new().no_pool();
    for _ in 0..2 {
        let r = client
            .get(&format!("https://localhost:{}/n", s.port))
            .unwrap();
        assert_eq!(r.text(), "h2:GET /n 0");
    }
    assert_eq!(s.accepts.load(Ordering::SeqCst), 2);
}
