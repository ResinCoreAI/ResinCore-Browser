//! Web-platform-tests reftests for positioning and overflow (phase-3 §20.3, WP-L1).
//!
//! The tests are vendored under `crates/patina-layout/tests/data/wpt-position/` (see its
//! `SOURCE.md` for the upstream commit and the selection rule). Each test is a `<link
//! rel="match">` reftest: the test and its reference are rendered through the whole pipeline
//! at 800 x 600 and must give the same pixels, within the test's `<meta name="fuzzy">` if it
//! has one.
//!
//! Known failures are listed in [`KNOWN_FAILURES`] with the reason; a listed test that passes
//! fails the run (stale entry), as does an unlisted failure. At least 90 % of the selection
//! must pass.

use std::path::{Path, PathBuf};

use patina_gfx::Canvas;
use patina_render::{LoadOptions, Page, ResourceLoader, Viewport};

/// Tests that are vendored and run but fail, with the reason.
const KNOWN_FAILURES: &[(&str, &str)] = &[
    (
        "css/css-position/position-absolute-fit-content.html",
        "`max-height: fit-content`: patina-css computes intrinsic size keywords to `none`",
    ),
    (
        "css/css-position/sticky/position-sticky-stacking-context-002.html",
        "needs `linear-gradient` backgrounds (phase 3 paints background colours only)",
    ),
];

/// Vendored tests that are not run, with the reason (none: the selection rule already left out
/// what Patina cannot run).
const NOT_RUN: &[(&str, &str)] = &[];

/// The selection has this many tests; a smaller count means the harness found too little.
const MIN_TESTS: usize = 33;

const WIDTH: u32 = 800;
const HEIGHT: u32 = 600;

fn root() -> PathBuf {
    patina_testutil::workspace_root().join("crates/patina-layout/tests/data/wpt-position")
}

/// Loads linked style sheets from the vendored tree only (paths starting `/` are relative to
/// the tree's root, others to the document).
struct VendorLoader {
    root: PathBuf,
    dir: PathBuf,
}

impl ResourceLoader for VendorLoader {
    fn stylesheet(&self, href: &str) -> Option<String> {
        let path = resolve(&self.root, &self.dir, href)?;
        std::fs::read_to_string(path).ok()
    }
}

/// `href` resolved against `dir`, kept inside `root` (no `..` above it, no scheme).
fn resolve(root: &Path, dir: &Path, href: &str) -> Option<PathBuf> {
    if href.contains(':') || href.contains('?') || href.contains('#') {
        return None;
    }
    let (mut parts, rest): (Vec<String>, &str) = match href.strip_prefix('/') {
        Some(r) => (Vec::new(), r),
        None => {
            let rel = dir.strip_prefix(root).ok()?;
            (
                rel.components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect(),
                href,
            )
        }
    };
    for seg in rest.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s.to_owned()),
        }
    }
    let mut p = root.to_path_buf();
    p.extend(parts);
    p.is_file().then_some(p)
}

/// The `href` of `<link rel="match">`.
fn match_href(html: &str) -> Option<String> {
    for tag in html.split('<').filter(|t| t.starts_with("link")) {
        let tag = tag.split('>').next().unwrap_or("");
        if !(tag.contains("rel=\"match\"") || tag.contains("rel='match'")) {
            continue;
        }
        let start = tag.find("href=")? + 5;
        let rest = &tag[start..];
        let q = rest.chars().next()?;
        let rest = rest.strip_prefix(q)?;
        return Some(rest[..rest.find(q)?].to_owned());
    }
    None
}

/// `<meta name="fuzzy" content="maxDifference=a-b;totalPixels=c-d">`: (max difference, max
/// pixels).
fn fuzzy(html: &str) -> (u8, usize) {
    let Some(at) = html.find("name=\"fuzzy\"") else {
        return (0, 0);
    };
    let tag = &html[at..];
    let tag = &tag[..tag.find('>').unwrap_or(tag.len())];
    let Some(c) = tag.find("content=\"") else {
        return (0, 0);
    };
    let content = &tag[c + 9..];
    let content = &content[..content.find('"').unwrap_or(content.len())];
    let mut out = (0u8, 0usize);
    for part in content.split(';') {
        let (k, v) = part.split_once('=').unwrap_or(("", part));
        let hi = v.rsplit('-').next().unwrap_or(v).trim();
        match k.trim() {
            "maxDifference" | "" if out.0 == 0 => out.0 = hi.parse().unwrap_or(0),
            "totalPixels" | "" => out.1 = hi.parse().unwrap_or(0),
            _ => {}
        }
    }
    out
}

fn render(root: &Path, path: &Path) -> Canvas {
    let mut html = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    // `.xht` files are XHTML, which browsers parse as XML; Patina parses HTML only. The one
    // XML-only construct in the vendored files is a `<![CDATA[ ... ]]>` wrapper inside
    // `<style>`, which the HTML parser would hand to CSS: drop the two markers.
    if path.extension().is_some_and(|e| e == "xht") {
        let text = String::from_utf8_lossy(&html)
            .replace("<![CDATA[", "")
            .replace("]]>", "");
        html = text.into_bytes();
    }
    let doc = patina_html::parse_bytes(
        &patina_html::ByteInput {
            bytes: &html,
            override_label: None,
            transport_label: Some(b"utf-8"),
            host: None,
            locale: None,
        },
        &patina_html::ParseOptions::default(),
    )
    .document;
    let loader = VendorLoader {
        root: root.to_path_buf(),
        dir: path.parent().unwrap_or(root).to_path_buf(),
    };
    let opts = LoadOptions {
        loader: &loader,
        ..LoadOptions::default()
    };
    let mut page = Page::from_document_with(doc, Viewport::new(WIDTH, HEIGHT), &opts);
    page.render_viewport(0, WIDTH, HEIGHT)
}

fn tests(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut dirs = vec![root.join("css/css-position"), root.join("css/css-overflow")];
    while let Some(d) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
            } else if matches!(
                p.extension().and_then(|x| x.to_str()),
                Some("html" | "htm" | "xht")
            ) && std::fs::read_to_string(&p).is_ok_and(|t| match_href(&t).is_some())
            {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

#[test]
fn wpt_position_and_overflow_reftests() {
    let root = root();
    let all = tests(&root);
    assert!(
        all.len() >= MIN_TESTS,
        "found {} tests, expected at least {MIN_TESTS}",
        all.len()
    );
    let name = |p: &Path| {
        p.strip_prefix(&root)
            .unwrap_or(p)
            .to_string_lossy()
            .replace('\\', "/")
    };
    let mut passed = Vec::new();
    let mut failed = Vec::new();
    let mut run = 0;
    for path in &all {
        let n = name(path);
        if NOT_RUN.iter().any(|(t, _)| *t == n) {
            continue;
        }
        run += 1;
        let html = std::fs::read_to_string(path).unwrap_or_default();
        let href = match_href(&html).unwrap_or_default();
        let dir = path.parent().unwrap_or(&root);
        let Some(reference) = resolve(&root, dir, &href) else {
            failed.push(format!("{n}: reference {href} not vendored"));
            continue;
        };
        let (max_diff, max_pixels) = fuzzy(&html);
        let a = render(&root, path);
        let b = render(&root, &reference);
        let white = patina_gfx::premultiply(patina_gfx::Rgba::WHITE);
        // A test that draws nothing only matches a blank reference.
        let blank_ref = name(&reference).ends_with("blank.html");
        if !blank_ref && a.pixels.iter().all(|p| *p == white) {
            failed.push(format!("{n}: draws nothing"));
            continue;
        }
        let mut bad = 0usize;
        let mut worst = 0u8;
        for (x, y) in a.pixels.iter().zip(&b.pixels) {
            let d = (0..4)
                .map(|i| ((x >> (8 * i)) & 0xFF).abs_diff((y >> (8 * i)) & 0xFF) as u8)
                .max()
                .unwrap_or(0);
            if d > max_diff {
                bad += 1;
            }
            worst = worst.max(d);
        }
        if bad > max_pixels {
            failed.push(format!("{n}: {bad} pixels differ (worst {worst})"));
            // `PATINA_WPT_DUMP=<dir>` writes both renderings of each failure for a person.
            if let Ok(out) = std::env::var("PATINA_WPT_DUMP") {
                let stem = n.replace('/', "_");
                for (c, suffix) in [(&a, "test"), (&b, "ref")] {
                    if let Some(png) =
                        patina_testutil::png::encode_rgba(WIDTH, HEIGHT, &c.to_rgba8())
                    {
                        let _ = std::fs::write(
                            Path::new(&out).join(format!("{stem}.{suffix}.png")),
                            png,
                        );
                    }
                }
            }
        } else {
            passed.push(n);
        }
    }
    let rate = passed.len() * 100 / run.max(1);
    println!(
        "WPT position/overflow: {} of {run} pass ({rate} %), {} not run",
        passed.len(),
        NOT_RUN.len()
    );
    for f in &failed {
        println!("  FAIL {f}");
    }
    let unexpected: Vec<&String> = failed
        .iter()
        .filter(|f| {
            !KNOWN_FAILURES
                .iter()
                .any(|(t, _)| f.starts_with(&format!("{t}:")))
        })
        .collect();
    let stale: Vec<&&str> = KNOWN_FAILURES
        .iter()
        .map(|(t, _)| t)
        .filter(|t| passed.iter().any(|p| p == *t))
        .collect();
    assert!(
        unexpected.is_empty(),
        "unexpected failures: {unexpected:#?}"
    );
    assert!(stale.is_empty(), "listed as failing but pass: {stale:?}");
    assert!(
        passed.len() * 10 >= run * 9,
        "pass rate {rate} % is below 90 %"
    );
}

#[test]
fn resolver_stays_inside_the_vendored_tree() {
    let root = root();
    let dir = root.join("css/css-position");
    assert!(resolve(&root, &dir, "../../common/blank.html").is_some());
    assert!(resolve(&root, &dir, "/css/reference/blank.html").is_some());
    assert!(resolve(&root, &dir, "../../../LICENSE.md").is_none());
    assert!(resolve(&root, &dir, "../../../../../../Cargo.toml").is_none());
    assert!(resolve(&root, &dir, "http://example.test/a.css").is_none());
    assert_eq!(
        fuzzy(r#"<meta name="fuzzy" content="maxDifference=0-3;totalPixels=0-120">"#),
        (3, 120)
    );
}
