//! `resincore render --scripts`: a page whose script changes the document after a timer and
//! after a `fetch` draws those changes, where `render` without scripts draws the page as
//! the server sent it. Page errors and console messages go to stderr.

mod common;

use std::process::Output;

use common::{Reply, Server, code, response};

fn fixture(name: &str) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/scripted")
        .join(name);
    std::fs::read(path).expect("fixture")
}

/// A loopback server of the fixture folder: `/` is `index.html`, `/data.txt` the text the
/// page fetches.
fn serve() -> Server {
    Server::start(|req| match req.path() {
        "/" => Reply::Send(response(
            "200 OK",
            "Content-Type: text/html; charset=utf-8\r\n",
            &fixture("index.html"),
        )),
        "/data.txt" => Reply::Send(response(
            "200 OK",
            "Content-Type: text/plain; charset=utf-8\r\n",
            &fixture("data.txt"),
        )),
        "/media.html" => Reply::Send(response(
            "200 OK",
            "Content-Type: text/html; charset=utf-8\r\n",
            &fixture("media.html"),
        )),
        _ => Reply::Send(response("404 Not Found", "", b"")),
    })
}

fn temp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("resincore-scripted-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir.join(name)
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// Decoded PNG: width, height, RGBA rows.
struct Picture {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl Picture {
    fn read(path: &std::path::Path) -> Picture {
        let bytes = std::fs::read(path).expect("PNG written");
        let b = resincore_image::decode(&bytes, None, &resincore_image::Limits::default())
            .expect("PNG decodes");
        Picture {
            width: b.width,
            height: b.height,
            rgba: b.rgba,
        }
    }

    fn at(&self, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * self.width + x) * 4) as usize;
        [self.rgba[i], self.rgba[i + 1], self.rgba[i + 2]]
    }

    fn rows(&self, from: u32, to: u32) -> &[u8] {
        let stride = (self.width * 4) as usize;
        &self.rgba[from as usize * stride..to as usize * stride]
    }
}

const WHITE: [u8; 3] = [255, 255, 255];
const GREEN: [u8; 3] = [0, 128, 0];
const BLUE: [u8; 3] = [0, 0, 255];

fn render(url: &str, png: &std::path::Path, extra: &[&str]) -> Output {
    let mut c = common::resincore();
    c.args(["render", url, "--png"])
        .arg(png)
        .args(["--width", "640", "--height", "400"])
        .args(extra);
    c.output().expect("run resincore")
}

#[test]
fn scripts_change_the_picture_where_they_change_the_page() {
    let server = serve();
    let url = server.url("/");
    let plain_png = temp("plain.png");
    let scripted_png = temp("scripted.png");

    let plain = render(&url, &plain_png, &[]);
    assert_eq!(code(&plain), 0, "stderr: {}", stderr(&plain));
    let scripted = render(
        &url,
        &scripted_png,
        &["--scripts", "--wait", "5000", "--console"],
    );
    let err = stderr(&scripted);
    assert_eq!(code(&scripted), 0, "stderr: {err}");

    let a = Picture::read(&plain_png);
    let b = Picture::read(&scripted_png);
    assert_eq!((a.width, a.height), (640, 400));
    assert_eq!((b.width, b.height), (640, 400));
    // Without scripts both boxes keep the page's white background.
    assert_eq!(a.at(590, 50), WHITE, "timer box, no scripts");
    assert_eq!(a.at(590, 150), WHITE, "fetched box, no scripts");
    // With them the timer and the fetch answer turned both green.
    assert_eq!(b.at(590, 50), GREEN, "timer box after setTimeout\n{err}");
    assert_eq!(b.at(590, 150), GREEN, "fetched box after fetch\n{err}");
    // Script touched nothing below the two boxes.
    assert_eq!(a.at(590, 250), BLUE);
    assert_eq!(b.at(590, 250), BLUE);
    assert!(
        a.rows(200, 400) == b.rows(200, 400),
        "rows below the boxes differ"
    );
    assert!(a.rows(0, 200) != b.rows(0, 200));

    // The console and the page's uncaught error reach stderr, with the count.
    assert!(err.contains("console.log: fixture script ran"), "{err}");
    assert!(err.contains("fixture error"), "{err}");
    assert!(err.contains("1 page error (1 uncaught exception)"), "{err}");

    // Without --console only the error is printed.
    let quiet = render(&url, &scripted_png, &["--scripts"]);
    let err = stderr(&quiet);
    assert_eq!(code(&quiet), 0, "stderr: {err}");
    assert!(!err.contains("fixture script ran"), "{err}");
    assert!(
        err.contains("page error: ") && err.contains("fixture error"),
        "{err}"
    );
    let c = Picture::read(&scripted_png);
    assert_eq!(c.at(590, 50), GREEN);

    let _ = std::fs::remove_file(&plain_png);
    let _ = std::fs::remove_file(&scripted_png);
}

#[test]
fn match_media_sees_reduced_motion_while_parsing_and_after_load() {
    let server = serve();
    let url = server.url("/media.html");
    let png = temp("media.png");
    for (flag, want) in [(Some("--reduced-motion"), "true"), (None, "false")] {
        let mut extra = vec!["--scripts", "--wait", "3000", "--console"];
        extra.extend(flag);
        let out = render(&url, &png, &extra);
        let err = stderr(&out);
        assert_eq!(code(&out), 0, "stderr: {err}");
        assert!(
            err.contains(&format!("parse: reduce={want}")),
            "{flag:?}: {err}"
        );
        assert!(
            err.contains(&format!("load: reduce={want}")),
            "{flag:?}: {err}"
        );
    }
    let _ = std::fs::remove_file(&png);
}
