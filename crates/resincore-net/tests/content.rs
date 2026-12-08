//! Content decoding through the client, against an in-process server on
//! `127.0.0.1:0`. Compressed bodies are the `resincore-inflate` fixtures.

mod common;

use common::{Reply, Server, client, ok, ok_with};
use resincore_net::{Error, Limits, Method, Request};

const TEXT: &[u8] = include_bytes!("../../resincore-inflate/tests/data/text.txt");
const TEXT_GZ: &[u8] = include_bytes!("../../resincore-inflate/tests/data/text.l6.gz");
const TEXT_ZLIB: &[u8] = include_bytes!("../../resincore-inflate/tests/data/text.l6.zlib");
const TEXT_RAW: &[u8] = include_bytes!("../../resincore-inflate/tests/data/text.l6.deflate");
const BOMB: &[u8] = include_bytes!("../../resincore-inflate/tests/data/bomb.gz");

fn serve_encoded(encoding: &'static str, body: &'static [u8]) -> Server {
    Server::start(move |_| Reply::Send(ok_with(&format!("Content-Encoding: {encoding}\r\n"), body)))
}

#[test]
fn accept_encoding_follows_accept_compressed() {
    let server = Server::start(|_| Reply::Send(ok("x")));
    client().get(&server.url("/")).unwrap();
    client()
        .accept_compressed(false)
        .get(&server.url("/"))
        .unwrap();
    let seen = server.seen();
    assert!(
        seen[0]
            .head
            .contains("\r\nAccept-Encoding: gzip, deflate, br\r\n"),
        "{}",
        seen[0].head
    );
    assert!(
        seen[1].head.contains("\r\nAccept-Encoding: identity\r\n"),
        "{}",
        seen[1].head
    );
    assert!(client().accepts_compressed());
    assert!(!client().accept_compressed(false).accepts_compressed());
}

#[test]
fn every_supported_coding_is_decoded() {
    for (encoding, body) in [
        ("gzip", TEXT_GZ),
        ("x-gzip", TEXT_GZ),
        ("GZIP", TEXT_GZ),
        ("deflate", TEXT_ZLIB),
        ("deflate", TEXT_RAW),
        ("identity, gzip", TEXT_GZ),
    ] {
        let server = serve_encoded(encoding, body);
        let response = client().get(&server.url("/")).unwrap();
        assert!(response.content_decoded, "{encoding}");
        assert!(response.body == TEXT, "{encoding}");
        // Headers stay as sent.
        assert_eq!(response.headers.get("content-encoding"), Some(encoding));
        assert_eq!(
            response.headers.get("content-length"),
            Some(body.len().to_string().as_str())
        );
    }
}

#[test]
fn brotli_is_decoded() {
    const ALICE: &[u8] = include_bytes!("../../resincore-brotli/tests/data/alice29.txt");
    const ALICE_BR: &[u8] =
        include_bytes!("../../resincore-brotli/tests/data/alice29.txt.compressed");
    let server = serve_encoded("br", ALICE_BR);
    let response = client().get(&server.url("/")).unwrap();
    assert!(response.content_decoded);
    assert!(response.body == ALICE);
}

#[test]
fn identity_and_absent_codings_are_untouched() {
    for headers in ["", "Content-Encoding: identity\r\n"] {
        let server = Server::start(move |_| Reply::Send(ok_with(headers, b"plain")));
        let response = client().get(&server.url("/")).unwrap();
        assert!(!response.content_decoded);
        assert_eq!(response.body, b"plain");
    }
}

#[test]
fn unsupported_or_stacked_codings_are_errors() {
    for encoding in ["zstd", "br, gzip", "gzip, gzip", "deflate, gzip"] {
        let server = serve_encoded(encoding, TEXT_GZ);
        let err = client().get(&server.url("/")).unwrap_err();
        assert!(
            matches!(err, Error::Protocol("unsupported content coding")),
            "{encoding}: {err:?}"
        );
    }
    // Two header fields are stacked codings too.
    let server = Server::start(|_| {
        Reply::Send(ok_with(
            "Content-Encoding: gzip\r\nContent-Encoding: gzip\r\n",
            TEXT_GZ,
        ))
    });
    assert!(client().get(&server.url("/")).is_err());
}

#[test]
fn raw_mode_returns_the_body_as_sent() {
    let server = serve_encoded("gzip", TEXT_GZ);
    let response = client()
        .accept_compressed(false)
        .get(&server.url("/"))
        .unwrap();
    assert!(!response.content_decoded);
    assert_eq!(response.body, TEXT_GZ);
    // Not asked for, so not checked either: an unknown coding passes through.
    let server = serve_encoded("zstd", b"opaque");
    let response = client()
        .accept_compressed(false)
        .get(&server.url("/"))
        .unwrap();
    assert_eq!(response.body, b"opaque");
}

#[test]
fn bodiless_responses_are_not_decoded() {
    let server = Server::start(|r| {
        if r.head.starts_with("HEAD ") {
            Reply::Send(
                b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 99\r\n\r\n".to_vec(),
            )
        } else if r.head.starts_with("GET /204 ") {
            Reply::Send(b"HTTP/1.1 204 No Content\r\nContent-Encoding: br\r\n\r\n".to_vec())
        } else {
            Reply::Send(b"HTTP/1.1 304 Not Modified\r\nContent-Encoding: gzip\r\n\r\n".to_vec())
        }
    });
    let client = client();
    let url = resincore_url::Url::parse(&server.url("/")).unwrap();
    let head = client.send(Request::new(Method::Head, url)).unwrap();
    assert!(!head.content_decoded && head.body.is_empty());
    let no_content = client.get(&server.url("/204")).unwrap();
    assert!(!no_content.content_decoded);
    let not_modified = client.get(&server.url("/304")).unwrap();
    assert!(!not_modified.content_decoded);
    assert_eq!(server.accepts(), 1);
}

#[test]
fn empty_coded_body_is_accepted() {
    let server = serve_encoded("gzip", b"");
    let response = client().get(&server.url("/")).unwrap();
    assert!(!response.content_decoded);
    assert!(response.body.is_empty());
}

#[test]
fn corrupt_stream_is_an_error() {
    let mut corrupt = TEXT_GZ.to_vec();
    let n = corrupt.len();
    corrupt[n - 6] ^= 0xFF; // CRC-32
    let corrupt: &'static [u8] = corrupt.leak();
    let server = serve_encoded("gzip", corrupt);
    assert!(matches!(
        client().get(&server.url("/")),
        Err(Error::Protocol(_))
    ));
    let server = serve_encoded("gzip", &TEXT_GZ[..TEXT_GZ.len() / 2]);
    assert!(matches!(
        client().get(&server.url("/")),
        Err(Error::Protocol(_))
    ));
}

#[test]
fn compressed_responses_keep_the_connection_alive() {
    let server = serve_encoded("gzip", TEXT_GZ);
    let client = client();
    for _ in 0..3 {
        assert!(client.get(&server.url("/")).unwrap().body == TEXT);
    }
    assert_eq!(server.accepts(), 1);
}

#[test]
fn redirect_bodies_are_drained_not_decoded() {
    let server = Server::start(|r| {
        if r.head.starts_with("GET /old ") {
            // A body that would not even decode: it is discarded unread.
            Reply::Send(
                b"HTTP/1.1 302 Found\r\nLocation: /new\r\nContent-Encoding: br\r\nContent-Length: 4\r\n\r\njunk"
                    .to_vec(),
            )
        } else {
            Reply::Send(ok_with("Content-Encoding: gzip\r\n", TEXT_GZ))
        }
    });
    let response = client().get(&server.url("/old")).unwrap();
    assert!(response.content_decoded);
    assert!(response.body == TEXT);
    assert_eq!(server.accepts(), 1);
}

#[test]
fn decompression_limits_apply_through_the_client() {
    let server = serve_encoded("gzip", BOMB);
    let err = client().get(&server.url("/")).unwrap_err();
    assert!(matches!(err, Error::DecompressionLimit), "{err:?}");

    let small = client().limits(Limits {
        max_body_bytes: TEXT.len() - 1,
        ..Limits::default()
    });
    let server = serve_encoded("gzip", TEXT_GZ);
    assert!(matches!(
        small.get(&server.url("/")),
        Err(Error::BodyTooLarge)
    ));
}
