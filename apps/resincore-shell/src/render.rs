//! `resincore render`: draw a page offscreen into a PNG file (phase-2 design §9), plus the
//! page loading that `open` shares.
//!
//! ```text
//! resincore render <url|path> --png <file> [--width <n>] [--height <n> | --full]
//!                  [--animation-time <ms>] [--reduced-motion] [--color-scheme light|dark]
//!                  [--scripts [--wait <ms>] [--console]]
//! ```
//!
//! Pages go through `resincore-render`, the same pipeline as the window, the reftests and the
//! benchmarks. This module never touches `winit` (design §3 rule 2): `render` runs where
//! there is no display. With `--scripts` the page is loaded as a tab of the window loads it,
//! scripts and all ([`crate::scripted`]).

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use resincore_html::{ByteInput, ParseOptions};
use resincore_render::{DEFAULT_VIEWPORT, LoadOptions, MAX_SIDE, Page, ResourceLoader, Viewport};

use crate::dump::{self, EXIT_GENERAL, EXIT_USAGE, Failure, Kind};

/// Largest canvas side (phase-2 design §13, raster limits).
pub const MAX_CANVAS: u32 = MAX_SIDE;

/// Default size of `render` (and of the window of `open`).
pub const DEFAULT_WIDTH: u32 = DEFAULT_VIEWPORT.width;
/// Default height of `render`.
pub const DEFAULT_HEIGHT: u32 = DEFAULT_VIEWPORT.height;

/// Largest linked style sheet read from disk or the network.
const MAX_SHEET_BYTES: u64 = 4 << 20;

const USAGE: &str = "\
  resincore render <url|path> --png <file> [--width <n>] [--height <n> | --full]
                   [--animation-time <ms>] [--reduced-motion] [--color-scheme light|dark]
      draw the page offscreen into a PNG (default 1280x800; --full: the whole page,
      at most 16384 pixels high); --animation-time: run CSS animations and draw them
      <ms> milliseconds after they started (default: animations off);
      --reduced-motion: match prefers-reduced-motion: reduce;
      --color-scheme: the prefers-color-scheme to draw with (default light, whatever
      the system's setting, so output is reproducible)
      --scripts: load the page as a tab does (in this process): run its scripts, timers
      and fetches, wait for load, then until the network and timers are idle or --wait
      <ms> after the page committed (default 3000); page errors go to stderr with a
      count, --console prints every console message
";

/// A loaded page: where it came from and the laid-out page.
pub struct Document {
    /// What the address bar shows: the final URL after redirects, or the path as given.
    pub address: String,
    /// The page (document, styles, layout).
    pub page: Page,
}

impl Document {
    /// An empty page (`about:blank`).
    pub fn blank() -> Document {
        Document::from_html("about:blank", "")
    }

    /// An error page for `address`.
    pub fn error(address: &str, message: &str) -> Document {
        let html = format!(
            "<title>Cannot open page</title><h1>Cannot open this page</h1><p>{}</p><p>{}</p>",
            escape_html(address),
            escape_html(message)
        );
        Document::from_html(address, &html)
    }

    /// A page from HTML text, laid out for the default viewport.
    pub fn from_html(address: &str, html: &str) -> Document {
        Document {
            address: address.to_owned(),
            page: Page::load(html, DEFAULT_VIEWPORT),
        }
    }
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
    out
}

/// Loads `<link rel=stylesheet>` relative to the page: a URL page fetches over HTTP(S), a
/// local page reads files next to it (root-relative and absolute URLs are not loaded for
/// local pages).
enum Resources {
    Url(resincore_url::Url),
    Dir(PathBuf),
}

impl ResourceLoader for Resources {
    fn stylesheet(&self, href: &str) -> Option<String> {
        let bytes = match self {
            Resources::Url(base) => {
                let url = base.join(href).ok()?;
                if !matches!(url.scheme(), "http" | "https") {
                    return None;
                }
                let loaded = dump::load(url.as_str(), true).ok()?;
                if loaded.bytes.len() as u64 > MAX_SHEET_BYTES {
                    return None;
                }
                loaded.bytes
            }
            Resources::Dir(dir) => read_local(dir, href, MAX_SHEET_BYTES)?,
        };
        // Style sheets are read as UTF-8 (a BOM is dropped).
        let text = String::from_utf8_lossy(&bytes);
        Some(text.strip_prefix('\u{FEFF}').unwrap_or(&text).to_owned())
    }
}

/// Read `href` (a relative URL) from below `dir`, at most `max` bytes: only plain names below
/// the page's folder (no `..`, drive (`C:x.css`), root or UNC prefix), so a local page cannot
/// read files outside its folder. Root-relative and absolute URLs are not read.
fn read_local(dir: &Path, href: &str, max: u64) -> Option<Vec<u8>> {
    if href.starts_with('/') || href.starts_with('\\') || dump::scheme(href).is_some() {
        return None;
    }
    let rel = href.split(['?', '#']).next().unwrap_or("");
    let rel = percent_decode(rel)?;
    if rel.is_empty()
        || !Path::new(&rel).components().all(|c| {
            matches!(
                c,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        })
        || rel.contains(':')
    {
        return None;
    }
    let file = std::fs::File::open(dir.join(&rel)).ok()?;
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= max).then_some(bytes)
}

/// `%XX` escapes of a URL path decoded (UTF-8); `None` for a bad escape or a NUL.
fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    if out.contains(&0) {
        return None;
    }
    String::from_utf8(out).ok()
}

/// Largest image file `render` loads.
const MAX_IMAGE_BYTES: u64 = resincore_render::images::MAX_ENCODED_BYTES as u64;

/// Most subresource requests `render` answers for one page (images, web fonts with the
/// fallback sources of `@font-face`, and platform fallback fonts).
const MAX_SUBRESOURCES: usize = 4096;

/// Load the page's images (`<img>`), `@font-face` web fonts and platform fallback fonts: a
/// URL page fetches the first two over HTTP(S), a local page reads them from its folder with
/// the rules of [`read_local`]; fallback fonts for characters no face maps come from the OS
/// font directories, as the browser serves them to renderers. Failed images keep their alt
/// text; failed fonts keep the fallback font.
fn load_images(doc: &mut Document, target: &str, page_url: Option<&resincore_url::Url>) {
    doc.page.set_system_fonts(true);
    let dir = match page_url {
        Some(u) => {
            doc.page.set_image_base_url(u.as_str());
            None
        }
        None => {
            // Resolve sources against a file URL of the page's folder, then map them back.
            doc.page.set_image_base_url("file:///page/index.html");
            Some(
                Path::new(target)
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_default(),
            )
        }
    };
    // Every request is answered at once; an answer may ask for more (the next `src` of a
    // font whose source failed). The bounds are safeguards.
    let mut queue = std::collections::VecDeque::new();
    let mut answered = 0usize;
    for _ in 0..4 {
        queue.extend(doc.page.pending_resources());
        if queue.is_empty() {
            break;
        }
        while let Some(out) = queue.pop_front() {
            let resincore_render::PageOutput::RequestResource { req, url, kind } = out else {
                continue;
            };
            answered += 1;
            if answered > MAX_SUBRESOURCES {
                return;
            }
            let bytes = match &dir {
                _ if kind == resincore_ipc::types::ResourceKind::SystemFont => system_font(&url),
                Some(dir) => url
                    .strip_prefix("file:///page/")
                    .and_then(|rel| read_local(dir, rel, MAX_IMAGE_BYTES)),
                None => fetch_subresource(&url, kind, page_url),
            };
            let result = bytes
                .as_deref()
                .ok_or(resincore_ipc::renderer::ResourceError::Network);
            queue.extend(doc.page.resource_arrived(req, result));
        }
    }
}

/// A platform fallback font for a `SystemFont` request (what the browser answers).
fn system_font(url: &str) -> Option<Vec<u8>> {
    use resincore_text::font::fallback;
    let (class, chars) = fallback::parse_request(url)?;
    fallback::load_fallback(class, &chars)
}

/// Fetch an image or a web font of a URL page. Web fonts are CORS requests without cookies
/// (CSS Fonts 4 §4.8.2, as the browser's network layer does them): a cross-origin font must
/// be allowed by `Access-Control-Allow-Origin`.
fn fetch_subresource(
    url: &str,
    kind: resincore_ipc::types::ResourceKind,
    page_url: Option<&resincore_url::Url>,
) -> Option<Vec<u8>> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }
    if kind != resincore_ipc::types::ResourceKind::Font {
        return dump::load(url, true)
            .ok()
            .filter(|l| l.bytes.len() as u64 <= MAX_IMAGE_BYTES)
            .map(|l| l.bytes);
    }
    let target = resincore_url::Url::parse(url).ok()?;
    let page_origin = page_url?.origin().to_string();
    let mut request = resincore_net::Request::get(target.clone());
    let cross_origin = target.origin().to_string() != page_origin;
    if cross_origin {
        request = request.header("origin", &page_origin).ok()?;
    }
    let response = resincore_net::Client::new().send(request).ok()?;
    if !response.is_success() || response.body.len() as u64 > MAX_IMAGE_BYTES {
        return None;
    }
    let allowed = response.url.origin().to_string() == page_origin
        || match response
            .headers
            .get("access-control-allow-origin")
            .map(str::trim)
        {
            Some("*") => true,
            Some(a) => a == page_origin,
            None => false,
        };
    if !allowed {
        dump::warn(&format!("font blocked by CORS: {url}"));
        return None;
    }
    Some(response.body)
}

/// Fetch or read `target` (a URL or a path), parse it and lay it out for `viewport`, with the
/// exit codes of `dump`.
pub fn load_document_at(target: &str, viewport: Viewport) -> Result<Document, Failure> {
    let loaded = dump::load(target, false)?;
    let address = loaded
        .url
        .as_ref()
        .map_or_else(|| target.to_owned(), |u| u.as_str().to_owned());
    if loaded.kind == Kind::Plain {
        let text = String::from_utf8_lossy(&loaded.bytes);
        let html = format!("<pre>{}</pre>", escape_html(&text));
        return Ok(Document {
            address,
            page: Page::load(&html, viewport),
        });
    }
    let host = loaded
        .url
        .as_ref()
        .and_then(|u| u.host_str())
        .map(str::to_owned);
    let locale = dump::locale(None);
    let parsed = resincore_html::parse_bytes(
        &ByteInput {
            bytes: &loaded.bytes,
            override_label: None,
            transport_label: loaded.transport_label.as_deref().map(str::as_bytes),
            host: host.as_deref(),
            locale: locale.as_deref(),
        },
        &ParseOptions::default(),
    );
    let resources = match &loaded.url {
        Some(u) => Resources::Url(u.clone()),
        None => Resources::Dir(
            Path::new(target)
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default(),
        ),
    };
    let opts = LoadOptions {
        loader: &resources,
        ..LoadOptions::default()
    };
    Ok(Document {
        address,
        page: Page::from_document_with(parsed.document, viewport, &opts),
    })
}

/// [`load_document_at`] for the default viewport (the loader of `open`).
pub fn load_document(target: &str) -> Result<Document, Failure> {
    load_document_at(target, DEFAULT_VIEWPORT)
}

/// Parsed command line of `render`.
#[derive(Debug, PartialEq, Eq)]
struct Args {
    target: String,
    png: String,
    width: u32,
    /// `None`: `--full`.
    height: Option<u32>,
    /// `--animation-time`: run CSS animations and draw them this many ms in.
    animation_ms: Option<u64>,
    /// `--reduced-motion`.
    reduced_motion: bool,
    /// `--color-scheme` (default light).
    color_scheme: resincore_render::ColorScheme,
    /// `--scripts`: run the page's scripts as a tab does.
    scripts: bool,
    /// `--wait`: settle budget of `--scripts` (ms).
    wait_ms: u64,
    /// `--console`: print the page's console messages.
    console: bool,
}

/// Default settle budget of `--scripts` (ms).
const DEFAULT_WAIT_MS: u64 = 3000;
/// Largest `--wait` (ms): ten minutes.
const MAX_WAIT_MS: u64 = 600_000;

fn parse_args(args: &[String]) -> Result<Args, Failure> {
    let usage = |m: String| Failure::new(EXIT_USAGE, format!("{m}\n\nusage:\n{USAGE}"));
    let size = |name: &str, v: Option<&String>| -> Result<u32, Failure> {
        let v = v.ok_or_else(|| usage(format!("{name} needs a value")))?;
        v.parse::<u32>()
            .ok()
            .filter(|n| (1..=MAX_CANVAS).contains(n))
            .ok_or_else(|| usage(format!("{name} needs a number 1-{MAX_CANVAS}, not '{v}'")))
    };
    let mut target = None;
    let mut png = None;
    let mut width = DEFAULT_WIDTH;
    let mut height = None;
    let mut full = false;
    let mut animation_ms = None;
    let mut reduced_motion = false;
    let mut color_scheme = resincore_render::ColorScheme::Light;
    let mut scripts = false;
    let mut wait_ms = None;
    let mut console = false;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--png" => {
                png = Some(
                    it.next()
                        .cloned()
                        .ok_or_else(|| usage("--png needs a file".into()))?,
                );
            }
            "--width" => width = size("--width", it.next())?,
            "--height" => height = Some(size("--height", it.next())?),
            "--full" => full = true,
            "--animation-time" => {
                let v = it
                    .next()
                    .ok_or_else(|| usage("--animation-time needs a value".into()))?;
                animation_ms = Some(v.parse::<u64>().ok().filter(|n| *n <= 1 << 40).ok_or_else(
                    || usage(format!("--animation-time needs milliseconds, not '{v}'")),
                )?);
            }
            "--reduced-motion" => reduced_motion = true,
            "--color-scheme" => {
                let v = it
                    .next()
                    .ok_or_else(|| usage("--color-scheme needs light or dark".into()))?;
                color_scheme = resincore_render::ColorScheme::parse(v).ok_or_else(|| {
                    usage(format!("--color-scheme needs light or dark, not '{v}'"))
                })?;
            }
            "--scripts" => scripts = true,
            "--console" => console = true,
            "--wait" => {
                let v = it
                    .next()
                    .ok_or_else(|| usage("--wait needs a value".into()))?;
                wait_ms = Some(
                    v.parse::<u64>()
                        .ok()
                        .filter(|n| *n <= MAX_WAIT_MS)
                        .ok_or_else(|| {
                            usage(format!(
                                "--wait needs milliseconds 0-{MAX_WAIT_MS}, not '{v}'"
                            ))
                        })?,
                );
            }
            flag if flag.starts_with('-') => return Err(usage(format!("unknown option '{flag}'"))),
            positional => {
                if target.is_some() {
                    return Err(usage(format!("unexpected argument '{positional}'")));
                }
                target = Some(positional.to_owned());
            }
        }
    }
    if full && height.is_some() {
        return Err(usage("--height and --full cannot be used together".into()));
    }
    if !scripts && (wait_ms.is_some() || console) {
        return Err(usage("--wait and --console need --scripts".into()));
    }
    if scripts && animation_ms.is_some() {
        // Scripted pages animate on the real clock, as in the window.
        return Err(usage(
            "--animation-time cannot be used with --scripts".into(),
        ));
    }
    Ok(Args {
        target: target.ok_or_else(|| usage("render needs a URL or a path".into()))?,
        png: png.ok_or_else(|| usage("render needs --png <file>".into()))?,
        width,
        height: if full {
            None
        } else {
            Some(height.unwrap_or(DEFAULT_HEIGHT))
        },
        animation_ms,
        reduced_motion,
        color_scheme,
        scripts,
        wait_ms: wait_ms.unwrap_or(DEFAULT_WAIT_MS),
        console,
    })
}

/// Run `resincore render` with the arguments after `render`.
pub fn run(args: &[String]) -> Result<(), Failure> {
    let args = parse_args(args)?;
    let layout_height = args.height.unwrap_or(DEFAULT_HEIGHT);
    if args.scripts {
        let outcome = crate::scripted::render(&crate::scripted::Options {
            target: &args.target,
            width: args.width,
            height: args.height,
            layout_height,
            wait_ms: args.wait_ms,
            reduced_motion: args.reduced_motion,
        })?;
        crate::scripted::report(&outcome, args.console);
        write_png(&outcome.canvas, &args.png)?;
        dump::bench_report();
        return Ok(());
    }
    let mut doc = load_document_at(&args.target, Viewport::new(args.width, layout_height))?;
    // Before the fonts arrive, so the restyle (dark only) is done once.
    doc.page.set_color_scheme(args.color_scheme);
    let page_url = resincore_url::Url::parse(&doc.address)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"));
    load_images(&mut doc, &args.target, page_url.as_ref());
    if args.reduced_motion {
        doc.page.set_reduced_motion(true);
    }
    if let Some(ms) = args.animation_ms {
        // Animations start at frame time 0 and are drawn at `ms` (css-animations design §6).
        doc.page.set_animations_enabled(true);
        doc.page.advance_animations(0);
        doc.page.advance_animations(ms);
    }
    let canvas = match args.height {
        None => doc.page.render_full(),
        Some(h) => doc.page.render_viewport(0, args.width, h),
    };
    write_png(&canvas, &args.png)?;
    // Peak memory for `cargo xtask bench` (mem.*), only when it asks.
    dump::bench_report();
    Ok(())
}

fn write_png(canvas: &resincore_gfx::Canvas, path: &str) -> Result<(), Failure> {
    let mut png = Vec::new();
    resincore_gfx::encode_png(canvas, &mut png);
    std::fs::File::create(path)
        .and_then(|mut f| f.write_all(&png))
        .map_err(|e| Failure::new(EXIT_GENERAL, format!("{path}: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn parses_arguments() {
        let a = parse_args(&args(&["p.html", "--png", "o.png"])).expect("valid");
        assert_eq!(
            a,
            Args {
                target: "p.html".into(),
                png: "o.png".into(),
                width: 1280,
                height: Some(800),
                animation_ms: None,
                reduced_motion: false,
                color_scheme: resincore_render::ColorScheme::Light,
                scripts: false,
                wait_ms: DEFAULT_WAIT_MS,
                console: false,
            }
        );
        let a = parse_args(&args(&[
            "p.html",
            "--png",
            "o.png",
            "--color-scheme",
            "dark",
        ]))
        .expect("valid");
        assert_eq!(a.color_scheme, resincore_render::ColorScheme::Dark);
        let a = parse_args(&args(&[
            "--color-scheme",
            "LIGHT",
            "p.html",
            "--png",
            "o.png",
        ]))
        .expect("valid");
        assert_eq!(a.color_scheme, resincore_render::ColorScheme::Light);
        let a = parse_args(&args(&[
            "p.html",
            "--png",
            "o.png",
            "--scripts",
            "--wait",
            "500",
            "--console",
        ]))
        .expect("valid");
        assert_eq!((a.scripts, a.wait_ms, a.console), (true, 500, true));
        let a = parse_args(&args(&[
            "p.html",
            "--png",
            "o.png",
            "--animation-time",
            "1500",
            "--reduced-motion",
        ]))
        .expect("valid");
        assert_eq!((a.animation_ms, a.reduced_motion), (Some(1500), true));
        let a = parse_args(&args(&[
            "--full", "--width", "300", "--png", "o.png", "p.html",
        ]))
        .expect("valid");
        assert_eq!((a.width, a.height), (300, None));
        let a = parse_args(&args(&["p.html", "--png", "o.png", "--height", "16384"])).expect("ok");
        assert_eq!(a.height, Some(16384));
    }

    #[test]
    fn bad_arguments_exit_2() {
        for bad in [
            &[][..],
            &["p.html"][..],
            &["--png", "o.png"][..],
            &["p.html", "--png"][..],
            &["p.html", "--png", "o.png", "--width", "0"][..],
            &["p.html", "--png", "o.png", "--width", "16385"][..],
            &["p.html", "--png", "o.png", "--height", "-3"][..],
            &["p.html", "--png", "o.png", "--height", "9", "--full"][..],
            &["p.html", "q.html", "--png", "o.png"][..],
            &["p.html", "--png", "o.png", "--bogus"][..],
            &["p.html", "--png", "o.png", "--animation-time"][..],
            &["p.html", "--png", "o.png", "--animation-time", "-1"][..],
            &["p.html", "--png", "o.png", "--animation-time", "1s"][..],
            &["p.html", "--png", "o.png", "--color-scheme"][..],
            &["p.html", "--png", "o.png", "--color-scheme", "auto"][..],
            &["p.html", "--png", "o.png", "--wait", "100"][..],
            &["p.html", "--png", "o.png", "--console"][..],
            &["p.html", "--png", "o.png", "--scripts", "--wait"][..],
            &["p.html", "--png", "o.png", "--scripts", "--wait", "-5"][..],
            &["p.html", "--png", "o.png", "--scripts", "--wait", "600001"][..],
            &[
                "p.html",
                "--png",
                "o.png",
                "--scripts",
                "--animation-time",
                "5",
            ][..],
        ] {
            let e = parse_args(&args(bad)).expect_err("must fail");
            assert_eq!(e.code, EXIT_USAGE, "{bad:?}");
        }
    }

    #[test]
    fn pages_render_text() {
        let mut doc = Document::from_html("t", "<p>Hello world</p><p>สวัสดี</p>");
        let c = doc.page.render_viewport(0, 400, 100);
        assert_eq!((c.width, c.height), (400, 100));
        let dark = c.pixels.iter().filter(|&&p| p & 0xFF < 0x80).count();
        assert!(dark > 50, "text drawn ({dark} dark pixels)");
        // Scrolled past the end: background only.
        let h = doc.page.content_height() as i32;
        let past = doc.page.render_viewport(h, 400, 100);
        assert!(past.pixels.iter().all(|&p| p == past.pixels[0]));
        let mut blank = Document::blank();
        assert_eq!(blank.page.render_full().height, DEFAULT_HEIGHT);
    }

    #[test]
    fn linked_style_sheets_next_to_a_local_page() {
        let dir = std::env::temp_dir().join(format!("resincore-sheet-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(dir.join("a.css"), "p { color: rgb(255, 0, 0) }").expect("css");
        let r = Resources::Dir(dir.clone());
        assert_eq!(
            r.stylesheet("a.css?v=1").as_deref(),
            Some("p { color: rgb(255, 0, 0) }")
        );
        assert_eq!(r.stylesheet("/a.css"), None);
        assert_eq!(r.stylesheet("https://example.com/a.css"), None);
        assert_eq!(r.stylesheet("missing.css"), None);
        // Nothing outside the page's folder.
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).expect("sub");
        let inner = Resources::Dir(sub);
        assert_eq!(inner.stylesheet("../a.css"), None);
        assert_eq!(inner.stylesheet("./../a.css"), None);
        std::fs::write(dir.join("sub").join("b.css"), "p {}").expect("css");
        assert_eq!(inner.stylesheet("./b.css").as_deref(), Some("p {}"));
        let abs = dir.join("a.css");
        assert_eq!(inner.stylesheet(&abs.to_string_lossy()), None);
        assert_eq!(inner.stylesheet("C:a.css"), None);
        assert_eq!(inner.stylesheet(r"\\server\share\a.css"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
