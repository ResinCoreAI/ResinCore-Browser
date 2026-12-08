//! WPT `css/css-flexbox` reftests without script (phase-3 design §6.1, §19; WP-L2).
//!
//! The vendored copy is `crates/resincore-layout/tests/data/wpt-flexbox` (see its `SOURCE.md`).
//! Every test page with `<link rel=match>` (or `mismatch`) under `css/css-flexbox/` is
//! rendered at 800 x 600 next to its reference, the same way as the pairs of `reftest.rs`:
//! linked style sheets are loaded from the vendored tree, images are answered from it through
//! `Page::resource_arrived` (as a host answers them; nothing is fetched), and a
//! `<meta name=fuzzy>` of the test sets the allowed difference.
//!
//! Expectations are in `crates/resincore-layout/tests/wpt-flexbox-skip.txt`, one line per test:
//!
//! - `out-of-scope` — needs a feature phase 3 does not have (writing modes, XHTML-only
//!   syntax, …). Not counted in the pass rate (ADR 0022 rule 3).
//! - `fail` — in scope but failing, with the reason. Counted as a failure.
//!
//! A test that fails without a line, or that passes with a `fail` line, fails this test, so
//! the list never goes stale. Pages are rendered with the embedded fonts plus the Ahem test
//! font (`resincore_text::font::test_fonts`); if `Ahem.ttf` is missing, tests that use it are
//! skipped with the reason "needs Ahem". Two rates are reported: over all in-scope tests, and
//! over those that do not use Ahem.
//!
//! Environment (debugging): `RESINCORE_WPT_FILTER=<substring>` runs only matching tests (the
//! rate gate is then off), `RESINCORE_WPT_DUMP=<dir>` writes test and reference PNGs of every
//! failing test there, `RESINCORE_WPT_REPORT=<file>` writes one `status path` line per test.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use resincore_gfx::Canvas;
use resincore_ipc::renderer::ResourceError;
use resincore_ipc::types::ResourceKind;
use resincore_render::{LoadOptions, Page, PageOutput, ResourceLoader, Viewport};
use resincore_text::FontSet;

/// Lowest pass rate accepted, over the in-scope tests (with and without Ahem). The design asks
/// for 90% (§20.3, L2); this is a ratchet at the measured rate (91.9% / 91.7% after WP-L2b).
/// Raise it, never lower it.
const MIN_PASS_PERCENT: usize = 91;
/// Paint does not snap box edges to device pixels as browsers do, so boxes drawn over each
/// other with the same edge at a fractional position (a green item over a red container, the
/// usual "no red" test) leave an anti-aliased seam. With `n` boxes under the top one, all at
/// coverage `c`, the seam differs from the reference by `(1-c)(1-(1-c)^n)` of the colour
/// difference: at most 64 (n = 1), 98 (n = 2), 120 (n = 3) per channel. Differences up to 128
/// are tolerated on pixels that lie on a drawn edge of either image (a test's
/// `<meta name=fuzzy>` can allow more); elsewhere only [`FLAT_TOLERANCE`].
const SEAM_TOLERANCE: u8 = 128;
/// Allowed channel difference away from edges (rounding of blended colours).
const FLAT_TOLERANCE: u8 = 2;
const WIDTH: u32 = 800;
const HEIGHT: u32 = 600;

fn vendor_root() -> PathBuf {
    resincore_testutil::workspace_root().join("crates/resincore-layout/tests/data/wpt-flexbox")
}

fn skip_file() -> PathBuf {
    resincore_testutil::workspace_root().join("crates/resincore-layout/tests/wpt-flexbox-skip.txt")
}

/// The fonts pages are rendered with: the embedded faces plus the Ahem test font of WP-FT
/// (`crates/resincore-text/data/test-fonts/Ahem.ttf`), and whether Ahem is in the set. Without
/// the file, the embedded faces alone.
fn fonts() -> (Arc<FontSet>, bool) {
    match resincore_text::font::test_fonts::with_ahem() {
        Ok(set) => (Arc::new(set), true),
        Err(_) => (resincore_render::embedded_fonts(), false),
    }
}

// ------------------------------------------------------------------ tiny HTML scanning

/// Attributes of every `<name ...>` start tag in `html` (lowercased names, unquoted values).
fn tags(html: &str, name: &str) -> Vec<HashMap<String, String>> {
    let lower = html.to_ascii_lowercase();
    let open = format!("<{name}");
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(i) = lower[at..].find(&open) {
        let start = at + i + open.len();
        at = start;
        // The tag name must end here.
        if !lower[start..].starts_with(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>') {
            continue;
        }
        let Some(end) = tag_end(&html[start..]) else {
            break;
        };
        out.push(parse_attrs(&html[start..start + end]));
        at = start + end;
    }
    out
}

/// Offset of the `>` closing a tag, skipping quoted values.
fn tag_end(s: &str) -> Option<usize> {
    let mut quote = None;
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return Some(i),
            _ => {}
        }
    }
    None
}

fn parse_attrs(s: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let b: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && (b[i].is_whitespace() || b[i] == '/') {
            i += 1;
        }
        let ns = i;
        while i < b.len() && !b[i].is_whitespace() && b[i] != '=' && b[i] != '/' {
            i += 1;
        }
        let name: String = b[ns..i].iter().collect::<String>().to_ascii_lowercase();
        while i < b.len() && b[i].is_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if i < b.len() && b[i] == '=' {
            i += 1;
            while i < b.len() && b[i].is_whitespace() {
                i += 1;
            }
            if i < b.len() && (b[i] == '"' || b[i] == '\'') {
                let q = b[i];
                i += 1;
                let vs = i;
                while i < b.len() && b[i] != q {
                    i += 1;
                }
                value = b[vs..i].iter().collect();
                i += 1;
            } else {
                let vs = i;
                while i < b.len() && !b[i].is_whitespace() {
                    i += 1;
                }
                value = b[vs..i].iter().collect();
            }
        }
        if !name.is_empty() {
            out.entry(name).or_insert(value);
        }
    }
    out
}

/// Resolve `href` (relative to page `from`, or root-relative) inside the vendored tree.
fn resolve(root: &Path, from: &Path, href: &str) -> Option<PathBuf> {
    let href = href.split(['#', '?']).next().unwrap_or("");
    if href.is_empty() || href.contains(':') {
        return None;
    }
    let mut parts: Vec<String> = if href.starts_with('/') {
        Vec::new()
    } else {
        let rel = from.parent()?.strip_prefix(root).ok()?;
        rel.components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect()
    };
    for seg in href.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s.to_owned()),
        }
    }
    let mut p = root.to_path_buf();
    for s in parts {
        p.push(s);
    }
    Some(p)
}

/// Loads linked style sheets of one page from the vendored tree.
struct Loader<'a> {
    root: &'a Path,
    page: &'a Path,
}

impl ResourceLoader for Loader<'_> {
    fn stylesheet(&self, href: &str) -> Option<String> {
        let p = resolve(self.root, self.page, href)?;
        std::fs::read_to_string(p).ok()
    }
}

/// `<meta name=fuzzy content=...>`: largest allowed channel difference and pixel count.
fn fuzzy(html: &str) -> (u8, usize) {
    let mut out = (0u8, 0usize);
    for m in tags(html, "meta") {
        if m.get("name")
            .is_none_or(|n| !n.eq_ignore_ascii_case("fuzzy"))
        {
            continue;
        }
        let Some(content) = m.get("content") else {
            continue;
        };
        // An optional "<ref url>:" prefix, then "maxDifference=a-b;totalPixels=c-d" or
        // "a-b;c-d".
        let body = content.rsplit(':').next().unwrap_or("");
        let mut values = Vec::new();
        for part in body.split(';') {
            let v = part.split('=').next_back().unwrap_or("").trim();
            let hi = v.split('-').next_back().unwrap_or("").trim();
            values.push(hi.parse::<usize>().unwrap_or(0));
        }
        let d = values.first().copied().unwrap_or(0).min(255) as u8;
        let n = values.get(1).copied().unwrap_or(0);
        out = (out.0.max(d), out.1.max(n));
    }
    out
}

/// The URL a vendored page is loaded at: the vendored tree is served at the root of this
/// origin, so root-relative and relative `src` values resolve as on the WPT server (nothing
/// is fetched: the runner maps the URLs back to files).
const ORIGIN: &str = "http://wpt.test/";

/// Answers the page's image requests from the vendored tree, as a host does through
/// `Page::pending_resources` / `Page::resource_arrived` (WP-IM). A URL that cannot be served is
/// a network error (the page shows what it shows for a broken image) and is returned, so a
/// file missing from the vendored tree is reported instead of passing as two broken images.
/// `data:` URLs are not decoded by the runner (only SVG ones occur, and SVG is out of scope).
fn load_images(root: &Path, path: &Path, page: &mut Page) -> Vec<String> {
    let mut missing = Vec::new();
    let Ok(rel) = path.strip_prefix(root) else {
        return missing;
    };
    let rel = rel.to_string_lossy().replace('\\', "/");
    page.set_image_base_url(&format!("{ORIGIN}{rel}"));
    for out in page.pending_resources() {
        let PageOutput::RequestResource { req, url, kind } = out else {
            continue;
        };
        if kind == ResourceKind::Font {
            // `support/ahem.css` names `/fonts/Ahem.ttf` in `@font-face`; the page's font set
            // already has Ahem (as WPT expects it installed), so the web copy is not served.
            page.resource_arrived(req, Err(ResourceError::Network));
            continue;
        }
        let bytes = url
            .strip_prefix(ORIGIN)
            .and_then(|p| resolve(root, root, &format!("/{p}")))
            .and_then(|p| std::fs::read(p).ok());
        if bytes.is_none() && !url.starts_with("data:") {
            missing.push(url.clone());
        }
        let result = bytes.as_deref().ok_or(ResourceError::Network);
        page.resource_arrived(req, result);
    }
    missing
}

/// Renders a page; `Err` names an image it links that is not in the vendored tree.
fn render(
    root: &Path,
    path: &Path,
    html: &str,
    fonts: &Arc<FontSet>,
) -> std::result::Result<Canvas, String> {
    let doc = resincore_html::parse_str(html, &resincore_html::ParseOptions::default()).document;
    let loader = Loader { root, page: path };
    let opts = LoadOptions {
        loader: &loader,
        fonts: Arc::clone(fonts),
        ..LoadOptions::default()
    };
    let mut page = Page::from_document_with(doc, Viewport::new(WIDTH, HEIGHT), &opts);
    let missing = load_images(root, path, &mut page);
    if let Some(url) = missing.first() {
        return Err(format!("image {url} is not vendored"));
    }
    // Painting lays the page out again with the natural sizes of the images that arrived.
    Ok(page.render_viewport(0, WIDTH, HEIGHT))
}

/// HTML elements without an end tag.
const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// The engine has no XML parser: an XHTML page (`.xht`, `.xhtml`) is read as HTML after
/// removing CDATA markers (style sheets are wrapped in them) and expanding self-closing tags
/// of non-void elements (`<div/>` → `<div></div>`), which is what an XML parser would see.
fn xhtml_as_html(src: &str) -> String {
    // XML comments are dropped everywhere, `<style>` included (HTML keeps their text there).
    let mut plain = String::with_capacity(src.len());
    let mut rest = src;
    while let Some(i) = rest.find("<!--") {
        plain.push_str(&rest[..i]);
        rest = rest[i..].find("-->").map_or("", |j| &rest[i + j + 3..]);
    }
    plain.push_str(rest);
    let src = plain.replace("<![CDATA[", "").replace("]]>", "");
    let mut out = String::with_capacity(src.len());
    let mut rest = src.as_str();
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let name_len = rest[1..]
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(rest.len() - 1);
        let name = rest[1..1 + name_len].to_ascii_lowercase();
        match (name.is_empty(), tag_end(rest)) {
            (false, Some(end)) if rest[..end].ends_with('/') && !VOID.contains(&name.as_str()) => {
                out.push_str(&rest[..end - 1]);
                out.push_str(&format!("></{name}>"));
                rest = &rest[end + 1..];
            }
            _ => {
                out.push('<');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The text of a test page or reference, as HTML.
fn read_page(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    // Decoding removes a byte order mark (Encoding Standard, "decode").
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned();
    let xml = path.extension().is_some_and(|x| x == "xht" || x == "xhtml");
    Some(if xml { xhtml_as_html(&text) } else { text })
}

/// Largest channel difference between pixel `i` of `a` and pixel `j` of `b`.
fn pixel_diff(a: &[u8], i: usize, b: &[u8], j: usize) -> u8 {
    match (a.get(i * 4..i * 4 + 4), b.get(j * 4..j * 4 + 4)) {
        (Some(p), Some(q)) => p
            .iter()
            .zip(q)
            .map(|(x, y)| x.abs_diff(*y))
            .max()
            .unwrap_or(0),
        _ => 0,
    }
}

/// `true` when pixel `i` of `img` (an image `width` pixels wide) differs from one of its four
/// neighbours by more than `strict`: it lies on a drawn edge.
fn on_edge(img: &[u8], width: usize, i: usize, strict: u8) -> bool {
    let (x, len) = (i % width, img.len() / 4);
    let mut near = [None; 4];
    if x > 0 {
        near[0] = Some(i - 1);
    }
    if x + 1 < width {
        near[1] = Some(i + 1);
    }
    if i >= width {
        near[2] = Some(i - width);
    }
    if i + width < len {
        near[3] = Some(i + width);
    }
    near.into_iter()
        .flatten()
        .any(|j| pixel_diff(img, i, img, j) > strict)
}

/// Pixels that differ beyond what is allowed, and the largest difference. Away from drawn
/// edges a pixel may differ by `strict` (a test's fuzzy allowance, at least 2); on an edge of
/// either image (where the anti-aliased seams live) by `seam`. Flat regions are thus held
/// close, so a pale box that is missing or misplaced is still caught.
fn differences(a: &[u8], b: &[u8], width: usize, strict: u8, seam: u8) -> (usize, u8) {
    let mut count = 0;
    let mut worst = 0;
    let n = a.len().min(b.len()) / 4;
    for i in 0..n {
        let d = pixel_diff(a, i, b, i);
        worst = worst.max(d);
        if d > seam
            || (d > strict && !on_edge(a, width, i, strict) && !on_edge(b, width, i, strict))
        {
            count += 1;
        }
    }
    (count, worst)
}

// ------------------------------------------------------------------ cases

struct Case {
    /// Path relative to `css/css-flexbox/`, with `/` separators.
    name: String,
    path: PathBuf,
    reference: PathBuf,
    mismatch: bool,
}

fn discover(root: &Path) -> Vec<Case> {
    let base = root.join("css/css-flexbox");
    let mut out = Vec::new();
    let mut dirs = vec![base.clone()];
    while let Some(d) = dirs.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
        entries.sort();
        for p in entries {
            let file = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if p.is_dir() {
                if !matches!(
                    file.as_str(),
                    "reference" | "support" | "resources" | "crashtests"
                ) {
                    dirs.push(p);
                }
                continue;
            }
            if ![".html", ".htm", ".xht", ".xhtml"]
                .iter()
                .any(|x| file.ends_with(x))
            {
                continue;
            }
            let Ok(html) = std::fs::read_to_string(&p) else {
                continue;
            };
            for link in tags(&html, "link") {
                let rel = link
                    .get("rel")
                    .map(|r| r.to_ascii_lowercase())
                    .unwrap_or_default();
                if rel != "match" && rel != "mismatch" {
                    continue;
                }
                let Some(reference) = link.get("href").and_then(|h| resolve(root, &p, h)) else {
                    continue;
                };
                let name = p
                    .strip_prefix(&base)
                    .map(|r| r.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                out.push(Case {
                    name,
                    path: p.clone(),
                    reference,
                    mismatch: rel == "mismatch",
                });
                break;
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Expect {
    OutOfScope,
    Fail,
}

fn read_skips() -> HashMap<String, (Expect, String)> {
    let text = std::fs::read_to_string(skip_file()).unwrap_or_default();
    let mut out = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut it = line.splitn(3, char::is_whitespace);
        let name = it.next().unwrap_or("").to_owned();
        let kind = match it.next().unwrap_or("") {
            "out-of-scope" => Expect::OutOfScope,
            "fail" => Expect::Fail,
            other => panic!("wpt-flexbox-skip.txt: unknown kind '{other}' for {name}"),
        };
        let reason = it.next().unwrap_or("").trim().to_owned();
        assert!(
            !reason.is_empty(),
            "wpt-flexbox-skip.txt: {name} has no reason"
        );
        out.insert(name, (kind, reason));
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Outcome {
    Pass,
    Fail(String),
    NeedsAhem,
    /// The test page or its reference cannot be read.
    Broken(String),
}

/// Text of a page and the style sheets it links (to look for the Ahem font).
fn with_sheets(root: &Path, path: &Path, html: &str) -> String {
    let mut all = html.to_owned();
    for link in tags(html, "link") {
        let rel = link
            .get("rel")
            .map(|r| r.to_ascii_lowercase())
            .unwrap_or_default();
        if rel.split_whitespace().any(|r| r == "stylesheet") {
            if let Some(css) = link
                .get("href")
                .and_then(|h| resolve(root, path, h))
                .and_then(|p| std::fs::read_to_string(p).ok())
            {
                all.push_str(&css);
            }
        }
    }
    all
}

/// A rendering that is all one colour draws nothing.
fn blank(c: &Canvas) -> bool {
    let first = c.pixels.first().copied().unwrap_or(0);
    c.pixels.iter().all(|&p| p == first)
}

struct Result {
    outcome: Outcome,
    /// The test or its reference uses the Ahem font.
    ahem: bool,
    /// Passed with test and reference both drawing nothing.
    blank: bool,
}

fn run_case(
    root: &Path,
    case: &Case,
    (fonts, ahem): (&Arc<FontSet>, bool),
    dump: Option<&Path>,
) -> Result {
    let result = |outcome| Result {
        outcome,
        ahem: false,
        blank: false,
    };
    let Some(test_html) = read_page(&case.path) else {
        return result(Outcome::Broken("test unreadable".into()));
    };
    let Some(ref_html) = read_page(&case.reference) else {
        return result(Outcome::Broken(format!(
            "reference {} missing",
            case.reference.display()
        )));
    };
    let uses_ahem = with_sheets(root, &case.path, &test_html)
        .to_ascii_lowercase()
        .contains("ahem")
        || with_sheets(root, &case.reference, &ref_html)
            .to_ascii_lowercase()
            .contains("ahem");
    if uses_ahem && !ahem {
        return Result {
            outcome: Outcome::NeedsAhem,
            ahem: true,
            blank: false,
        };
    }
    let (test, reference) = match (
        render(root, &case.path, &test_html, fonts),
        render(root, &case.reference, &ref_html, fonts),
    ) {
        (Ok(t), Ok(r)) => (t, r),
        (Err(e), _) | (_, Err(e)) => return result(Outcome::Broken(e)),
    };
    let (tolerance, max_pixels) = fuzzy(&test_html);
    let strict = tolerance.max(FLAT_TOLERANCE);
    let (a, b) = (test.to_rgba8(), reference.to_rgba8());
    let width = test.width as usize;
    let (count, worst) = differences(&a, &b, width, strict, tolerance.max(SEAM_TOLERANCE));
    let same = count <= max_pixels;
    if same != case.mismatch {
        return Result {
            outcome: Outcome::Pass,
            ahem: uses_ahem,
            blank: blank(&test) && blank(&reference),
        };
    }
    if let Some(dir) = dump {
        let stem = case.name.replace(['/', '.'], "_");
        for (suffix, c) in [("test", &test), ("ref", &reference)] {
            if let Some(png) =
                resincore_testutil::png::encode_rgba(c.width, c.height, &c.to_rgba8())
            {
                let _ = std::fs::create_dir_all(dir);
                let _ = std::fs::write(dir.join(format!("{stem}-{suffix}.png")), png);
            }
        }
    }
    let why = if case.mismatch {
        "renders the same as its mismatch reference".to_owned()
    } else {
        format!("{count} pixels differ (largest {worst}, fuzzy {strict}/{max_pixels})")
    };
    Result {
        outcome: Outcome::Fail(why),
        ahem: uses_ahem,
        blank: false,
    }
}

#[test]
fn wpt_css_flexbox_reftests() {
    let root = vendor_root();
    let cases = discover(&root);
    let filter = std::env::var("RESINCORE_WPT_FILTER").ok();
    let dump = std::env::var("RESINCORE_WPT_DUMP").ok().map(PathBuf::from);
    let (fonts, ahem) = fonts();
    let skips = read_skips();
    assert!(
        filter.is_some() || cases.len() >= 900,
        "only {} reftests found under {}",
        cases.len(),
        root.display()
    );
    let selected: Vec<&Case> = cases
        .iter()
        .filter(|c| {
            filter
                .as_deref()
                .is_none_or(|f| f.split(',').any(|f| c.name.contains(f)))
        })
        .collect();

    // Render in a few threads (the machine is shared; keep it modest).
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, 4);
    let chunk = selected.len().div_ceil(threads).max(1);
    let mut results: Vec<Result> = Vec::with_capacity(selected.len());
    std::thread::scope(|s| {
        let handles: Vec<_> = selected
            .chunks(chunk)
            .map(|part| {
                let root = &root;
                let dump = dump.as_deref();
                let fonts = &fonts;
                s.spawn(move || {
                    part.iter()
                        .map(|c| run_case(root, c, (fonts, ahem), dump))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for h in handles {
            results.extend(h.join().expect("reftest thread"));
        }
    });

    let mut problems = Vec::new();
    let mut report = String::new();
    // Counts over the in-scope tests: all of them, and those without Ahem.
    let (mut pass, mut total) = (0usize, 0usize);
    let (mut pass_plain, mut total_plain) = (0usize, 0usize);
    let (mut out_of_scope, mut needs_ahem, mut blank_passes) = (0usize, 0usize, 0usize);
    // Counts over every test, out of scope included.
    let (mut raw_pass, mut raw_plain) = (0usize, (0usize, 0usize));
    for (case, r) in selected.iter().zip(&results) {
        let skip = skips.get(&case.name).map(|s| s.0);
        let passed = r.outcome == Outcome::Pass;
        raw_pass += usize::from(passed);
        if !r.ahem {
            raw_plain.1 += 1;
            raw_plain.0 += usize::from(passed);
        }
        let status = if skip == Some(Expect::OutOfScope) {
            out_of_scope += 1;
            "out-of-scope"
        } else {
            total += 1;
            pass += usize::from(passed);
            if !r.ahem {
                total_plain += 1;
                pass_plain += usize::from(passed);
            }
            blank_passes += usize::from(passed && r.blank);
            match (&r.outcome, skip) {
                (Outcome::NeedsAhem, _) => {
                    needs_ahem += 1;
                    "needs-ahem"
                }
                (Outcome::Pass, Some(Expect::Fail)) => {
                    problems.push(format!(
                        "{}: passes now; remove its line from wpt-flexbox-skip.txt",
                        case.name
                    ));
                    "pass"
                }
                (Outcome::Pass, _) => "pass",
                // An unreadable page or a missing image is a vendoring error, listed or not.
                (Outcome::Broken(why), _) => {
                    problems.push(format!("{}: {why}", case.name));
                    "FAIL"
                }
                (_, Some(Expect::Fail)) => "fail",
                (Outcome::Fail(why), _) => {
                    problems.push(format!("{}: {why}", case.name));
                    "FAIL"
                }
            }
        };
        report.push_str(&format!("{status} {}\n", case.name));
    }
    if let Ok(path) = std::env::var("RESINCORE_WPT_REPORT") {
        let _ = std::fs::write(path, &report);
    }
    // Lines for tests that no longer exist.
    if filter.is_none() {
        for name in skips.keys() {
            if !cases.iter().any(|c| &c.name == name) {
                problems.push(format!("wpt-flexbox-skip.txt names unknown test {name}"));
            }
        }
    }

    let pct = |a: usize, b: usize| {
        if b == 0 {
            100.0
        } else {
            a as f64 * 100.0 / b as f64
        }
    };
    println!(
        "WPT css-flexbox: {} reftests, {out_of_scope} out of scope, {total} in scope \
         ({needs_ahem} need the Ahem font, which is {}). Pass rate over all in-scope tests \
         {:.1}% ({pass}/{total}); over in-scope tests without Ahem {:.1}% \
         ({pass_plain}/{total_plain}); {blank_passes} of the passes draw nothing in both pages. \
         Over every test, out of scope included: {:.1}% ({raw_pass}/{}); without Ahem {:.1}% \
         ({}/{})",
        selected.len(),
        if ahem { "present" } else { "absent" },
        pct(pass, total),
        pct(pass_plain, total_plain),
        pct(raw_pass, selected.len()),
        selected.len(),
        pct(raw_plain.0, raw_plain.1),
        raw_plain.0,
        raw_plain.1,
    );
    assert!(
        problems.is_empty(),
        "WPT css-flexbox expectation mismatches:\n{}",
        problems.join("\n")
    );
    if filter.is_none() {
        assert!(
            pass * 100 >= total * MIN_PASS_PERCENT,
            "pass rate {pass}/{total} is below {MIN_PASS_PERCENT}%"
        );
        assert!(
            pass_plain * 100 >= total_plain * MIN_PASS_PERCENT,
            "pass rate {pass_plain}/{total_plain} is below {MIN_PASS_PERCENT}%"
        );
    }
}

#[test]
fn comparator_catches_pale_boxes_but_tolerates_seams() {
    // 8x8 white images; a lightgreen (144,238,144) 4x4 box differs by 111 from white.
    let white = vec![255u8; 8 * 8 * 4];
    let mut boxed = white.clone();
    for y in 2..6 {
        for x in 2..6 {
            let i = (y * 8 + x) * 4;
            boxed[i..i + 3].copy_from_slice(&[144, 238, 144]);
        }
    }
    // A missing pale box: its interior pixels are flat in the reference and differ.
    let (count, _) = differences(&boxed, &white, 8, FLAT_TOLERANCE, SEAM_TOLERANCE);
    assert!(count >= 4, "{count}");
    // A seam: one edge column of the box half covered (blend 50%) differs by ~56, tolerated.
    let mut seam = boxed.clone();
    for y in 2..6 {
        let i = (y * 8 + 1) * 4;
        seam[i..i + 3].copy_from_slice(&[200, 247, 200]);
    }
    assert_eq!(
        differences(&seam, &boxed, 8, FLAT_TOLERANCE, SEAM_TOLERANCE).0,
        0
    );
}

#[test]
fn fuzzy_meta_parses() {
    assert_eq!(
        fuzzy(r#"<meta name="fuzzy" content="maxDifference=0-2;totalPixels=0-100">"#),
        (2, 100)
    );
    assert_eq!(fuzzy(r#"<meta name=fuzzy content="0-1;0-5">"#), (1, 5));
    assert_eq!(
        fuzzy(r#"<meta name="fuzzy" content="ref.html:maxDifference=3;totalPixels=7">"#),
        (3, 7)
    );
    assert_eq!(fuzzy("<p>no meta</p>"), (0, 0));
}

#[test]
fn hrefs_resolve_inside_the_vendored_tree() {
    let root = Path::new("/v");
    let page = Path::new("/v/css/css-flexbox/a.html");
    assert_eq!(
        resolve(root, page, "support/x.css"),
        Some(PathBuf::from("/v/css/css-flexbox/support/x.css"))
    );
    assert_eq!(
        resolve(root, page, "/fonts/ahem.css"),
        Some(PathBuf::from("/v/fonts/ahem.css"))
    );
    assert_eq!(
        resolve(root, page, "../reference/r.html"),
        Some(PathBuf::from("/v/css/reference/r.html"))
    );
    assert_eq!(resolve(root, page, "../../../../etc/passwd"), None);
    assert_eq!(resolve(root, page, "http://example.com/x.css"), None);
}
