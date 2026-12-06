//! `resincore dump` over HTTP against an in-process server on `127.0.0.1`, and the exit
//! codes of design §9.4. Everything here is offline.

mod common;

use common::{Reply, Server, before_links, code, field, response, run, static10, stats};

fn gz(file: &str) -> Vec<u8> {
    let path = common::root().join("benches/data/static-10-l6").join(file);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn stdout(o: &std::process::Output) -> String {
    String::from_utf8(o.stdout.clone()).expect("stdout is UTF-8")
}

fn stderr(o: &std::process::Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// A redirect, then a gzip body labelled `charset=tis-620` on the same keep-alive
/// connection: the page has no meta, so only the header can make it Thai.
#[test]
fn gzip_keep_alive_redirect_and_tis_620_header() {
    let body = gz("th-blog-874-nometa.html.gz");
    let server = Server::start(move |req| match req.path() {
        "/start" => Reply::Send(response("302 Found", "Location: /page\r\n", b"")),
        "/page" => Reply::Send(response(
            "200 OK",
            "Content-Type: text/html; charset=tis-620\r\nContent-Encoding: gzip\r\n",
            &body,
        )),
        _ => Reply::Send(response("404 Not Found", "", b"")),
    });
    let out = run(&["dump", &server.url("/start"), "--stats"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));

    let seen = server.seen();
    let paths: Vec<&str> = seen.iter().map(|s| s.path()).collect();
    assert_eq!(paths, ["/start", "/page"]);
    assert_eq!(server.accepts(), 1, "the redirect reuses the connection");
    for s in &seen {
        let head = s.head.to_ascii_lowercase();
        assert!(
            head.contains("accept-encoding:") && head.contains("gzip"),
            "{}",
            s.head
        );
    }

    let text = stdout(&out);
    let golden =
        std::fs::read_to_string(static10("expected/th-blog-874-nometa.txt")).expect("blog golden");
    assert_eq!(before_links(&text), before_links(&golden));
    // Relative links resolve against the final URL, after the redirect.
    assert!(
        text.contains(&server.url("/")),
        "links are absolute: {text}"
    );

    let s = stats(&out);
    assert_eq!(field(&s, "encoding"), "windows-874");
    assert_eq!(field(&s, "encoding_source"), "Transport");
    assert_eq!(field(&s, "truncated"), "false");
    // bytes_in counts the decoded body, not the gzip stream.
    let raw = std::fs::read(static10("th-blog-874-nometa.html")).expect("page");
    assert_eq!(field(&s, "bytes_in"), raw.len().to_string());
}

#[test]
fn content_types_and_status() {
    let thai = [0xCA, 0xC7, 0xD1, 0xCA, 0xB4, 0xD5, b'\n']; // สวัสดี in TIS-620
    let server = Server::start(move |req| match req.path() {
        "/png" => Reply::Send(response(
            "200 OK",
            "Content-Type: image/png\r\n",
            b"<p>x</p>",
        )),
        "/plain" => Reply::Send(response(
            "200 OK",
            "Content-Type: text/plain; charset=tis-620\r\n",
            &thai,
        )),
        "/missing" => Reply::Send(response(
            "404 Not Found",
            "Content-Type: text/html\r\n",
            b"<h1>Not here</h1>",
        )),
        _ => Reply::Send(response("200 OK", "", b"<p>no content type</p>")),
    });

    let png = run(&["dump", &server.url("/png")]);
    assert_eq!(code(&png), 8, "stderr: {}", stderr(&png));
    assert!(png.stdout.is_empty());

    let forced = run(&["dump", &server.url("/png"), "--force-html"]);
    assert_eq!(code(&forced), 0, "stderr: {}", stderr(&forced));
    assert_eq!(stdout(&forced), "x\n");

    let plain = run(&["dump", &server.url("/plain")]);
    assert_eq!(code(&plain), 0, "stderr: {}", stderr(&plain));
    assert_eq!(stdout(&plain), "สวัสดี\n");

    let missing = run(&["dump", &server.url("/missing")]);
    assert_eq!(code(&missing), 0, "an HTTP error page is still a page");
    assert!(stderr(&missing).contains("warning"), "{}", stderr(&missing));
    assert!(
        stdout(&missing).contains("# Not here"),
        "{}",
        stdout(&missing)
    );

    let untyped = run(&["dump", &server.url("/untyped")]);
    assert_eq!(code(&untyped), 0);
    assert_eq!(stdout(&untyped), "no content type\n");
}

#[test]
fn exit_codes() {
    // 2: bad arguments.
    assert_eq!(code(&run(&["dump"])), 2);
    assert_eq!(code(&run(&["dump", "a.html", "--bogus"])), 2);
    assert_eq!(code(&run(&["dump", "a.html", "--width", "wide"])), 2);
    assert_eq!(
        code(&run(&["dump", "a.html", "--charset", "no-such-charset"])),
        2
    );
    assert_eq!(code(&run(&["dump", "a.html", "b.html"])), 2);
    // 3: bad URL or scheme.
    assert_eq!(code(&run(&["dump", "file:///tmp/a.html"])), 3);
    assert_eq!(code(&run(&["dump", "ftp://example.com/"])), 3);
    assert_eq!(code(&run(&["dump", "http://exa mple.com/"])), 3);
    // 1: a path that cannot be read.
    let missing = static10("no-such-page.html");
    assert_eq!(code(&run(&["dump", missing.to_str().expect("path")])), 1);
    // 4: nothing listens on a port that was just released.
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        l.local_addr().expect("addr").port()
    };
    let refused = run(&["dump", &format!("http://127.0.0.1:{port}/")]);
    assert_eq!(code(&refused), 4, "stderr: {}", stderr(&refused));
}

#[test]
fn malformed_response_and_redirect_loop() {
    let server = Server::start(|req| match req.path() {
        "/loop" => Reply::Send(response("302 Found", "Location: /loop\r\n", b"")),
        _ => Reply::Send(b"this is not HTTP\r\n\r\n".to_vec()),
    });
    let bad = run(&["dump", &server.url("/bad")]);
    assert_eq!(code(&bad), 6, "stderr: {}", stderr(&bad));
    let looped = run(&["dump", &server.url("/loop")]);
    assert_eq!(code(&looped), 7, "stderr: {}", stderr(&looped));
}

/// An `https` URL whose server answers the TLS handshake with plain text.
#[test]
fn tls_failure() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let thread = std::thread::spawn(move || {
        use std::io::{Read, Write};
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(
                b"HTTP/1.1 400 Bad Request
Content-Length: 0

",
            );
        }
    });
    let out = run(&["dump", &format!("https://localhost:{port}/")]);
    let _ = thread.join();
    assert_eq!(code(&out), 5, "stderr: {}", stderr(&out));
}

#[test]
fn stats_output_and_tree_flags() {
    let page = static10("en-forms-misc.html");
    let page = page.to_str().expect("path");
    let dir = std::env::temp_dir().join(format!("resincore-dump-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let file = dir.join("out.tree");
    let out = run(&[
        "dump",
        page,
        "--tree",
        "--stats",
        "-o",
        file.to_str().expect("path"),
    ]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert!(out.stdout.is_empty(), "-o writes to the file only");
    let written = std::fs::read(&file).expect("output file");
    let golden = std::fs::read(static10("expected/en-forms-misc.tree")).expect("golden");
    assert_eq!(written, golden);
    let _ = std::fs::remove_dir_all(&dir);

    let s = stats(&out);
    for key in [
        "bytes_in",
        "nodes",
        "dom_structural_bytes",
        "text_bytes",
        "parse_errors",
        "fetch_us",
        "parse_us",
        "render_us",
    ] {
        let v: f64 = field(&s, key)
            .parse()
            .unwrap_or_else(|_| panic!("{key} is a number"));
        assert!(v >= 0.0, "{key}");
    }
    assert_eq!(field(&s, "encoding"), "UTF-8");
    assert_eq!(field(&s, "restarted"), "false");
    assert!(field(&s, "nodes").parse::<f64>().expect("nodes") > 100.0);

    // --width and --no-links change the text rendering.
    let narrow = run(&["dump", page, "--width", "40", "--no-links"]);
    assert_eq!(code(&narrow), 0);
    let text = stdout(&narrow);
    assert!(!text.contains("\nLinks:\n"), "--no-links drops the list");
    assert!(!text.contains("Account[2]"), "--no-links drops the markers");
    assert!(text.lines().filter(|l| l.chars().count() > 40).count() < 10);
}

/// The parser clones the selected option into `<selectedcontent>`; the text dump shows the
/// choice once, as the `[label ▾]` placeholder of the select.
#[test]
fn selectedcontent_is_shown_once() {
    let dir = std::env::temp_dir().join(format!("resincore-select-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let page = dir.join("select.html");
    std::fs::write(
        &page,
        "<!DOCTYPE html><select><button><selectedcontent></selectedcontent></button>\
         <option selected>Bangkok</option><option>Chiang Mai</option></select><p>after</p>",
    )
    .expect("write page");
    let path = page.to_str().expect("path");
    let tree = run(&["dump", path, "--tree"]);
    let text = run(&["dump", path]);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(stdout(&tree).contains("<selectedcontent>\n|           \"Bangkok\""));
    assert_eq!(code(&text), 0);
    assert_eq!(stdout(&text), "[Bangkok ▾]\n\nafter\n");
}
