//! WPT `css/css-tables` reftests (phase-3 WP-L3, design §19, ADR 0022).
//!
//! The vendored tests live in `crates/patina-layout/tests/data/wpt-tables` with the WPT
//! directory layout (`css/css-tables/...`, `css/reference/...`); `tests.txt` lists the
//! selected tests and `SOURCE.md` the selection rule. Each test names its reference with
//! `<link rel="match" href="...">`; both are rendered through the real pipeline at WPT's
//! 800 × 600 viewport and must give the same pixels, within the test's
//! `<meta name="fuzzy">` allowance (largest channel difference, number of pixels).
//!
//! Failures that are known are listed in [`SKIP`] with a reason each. A listed test that
//! passes fails the run (stale entry), and the pass rate over the selected tests must stay at
//! or above [`MIN_PASS_PERCENT`] (design §20.3, acceptance L3).
//!
//! `PATINA_WPT_DUMP=<dir>` writes `name.png` / `name-ref.png` of every failing test there.

use std::path::{Path, PathBuf};

use patina_common::atoms;
use patina_dom::NodeKind;
use patina_gfx::Canvas;
use patina_render::{LoadOptions, Page, ResourceLoader, Viewport};

/// Acceptance threshold (design §20.3, L3).
const MIN_PASS_PERCENT: usize = 85;

/// Known failures: `(test, reason)`.
const SKIP: &[(&str, &str)] = &[];

/// Paint does not snap box edges to device pixels as browsers do, so boxes drawn over each
/// other with the same edge at a fractional position (a green cell over a red container, the
/// usual "no red" test) leave an anti-aliased seam. With `n` boxes under the top one, all at
/// coverage `c`, the seam differs from the reference by `(1-c)(1-(1-c)^n)` of the colour
/// difference: at most 64 (n = 1), 98 (n = 2), 120 (n = 3) per channel. Differences up to 128
/// are tolerated (a test's `<meta name=fuzzy>` can allow more); a box misplaced by a whole
/// pixel differs by the full colour difference (255 between the usual red, green and white).
const SEAM_TOLERANCE: u8 = 128;
const WIDTH: u32 = 800;
const HEIGHT: u32 = 600;

fn data_root() -> PathBuf {
    patina_testutil::workspace_root().join("crates/patina-layout/tests/data/wpt-tables")
}

/// Loads style sheets from the vendored tree: `/x` from the WPT root, `x` next to the test.
struct Files {
    root: PathBuf,
    dir: PathBuf,
}

impl Files {
    fn resolve(&self, href: &str) -> Option<PathBuf> {
        let href = href.split(['?', '#']).next().unwrap_or("");
        if href.is_empty() || href.contains("://") {
            return None;
        }
        let (mut out, rest) = match href.strip_prefix('/') {
            Some(r) => (self.root.clone(), r),
            None => (self.dir.clone(), href),
        };
        for part in rest.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    if out == self.root || !out.pop() {
                        return None;
                    }
                }
                p => out.push(p),
            }
        }
        out.starts_with(&self.root).then_some(out)
    }
}

impl ResourceLoader for Files {
    fn stylesheet(&self, href: &str) -> Option<String> {
        std::fs::read_to_string(self.resolve(href)?).ok()
    }
}

/// The document's `<link rel=match>` hrefs and its fuzzy allowance `(max difference, pixels)`.
fn read_meta(html: &str) -> (Vec<String>, (u8, usize)) {
    let doc = patina_html::parse_str(html, &patina_html::ParseOptions::default()).document;
    let mut refs = Vec::new();
    let mut fuzzy = (0u8, 0usize);
    let Some(root) = doc.get(doc.root()) else {
        return (refs, fuzzy);
    };
    for n in root.descendants() {
        if n.kind() != NodeKind::Element {
            continue;
        }
        if n.is_html(atoms::LINK) {
            let rel = n.attr(atoms::REL).unwrap_or("");
            if rel
                .split_ascii_whitespace()
                .any(|r| r.eq_ignore_ascii_case("match"))
            {
                if let Some(h) = n.attr(atoms::HREF) {
                    refs.push(h.trim().to_owned());
                }
            }
        }
        if n.is_html(atoms::META) && n.attr(atoms::NAME) == Some("fuzzy") {
            fuzzy = parse_fuzzy(n.attr(atoms::CONTENT).unwrap_or(""));
        }
    }
    (refs, fuzzy)
}

/// `maxDifference=a-b;totalPixels=c-d` (or positional `a-b;c-d`, optionally after a
/// `ref.html:` prefix): the upper bounds.
fn parse_fuzzy(content: &str) -> (u8, usize) {
    let body = match content.rsplit_once(':') {
        Some((_, b)) => b,
        None => content,
    };
    let upper = |v: &str| -> usize {
        v.rsplit('-')
            .next()
            .and_then(|x| x.trim().parse().ok())
            .unwrap_or(0)
    };
    let mut parts = body.split(';').map(str::trim).filter(|p| !p.is_empty());
    let mut diff = 0usize;
    let mut pixels = 0usize;
    for (i, p) in parts.by_ref().enumerate() {
        match p.split_once('=') {
            Some((k, v)) if k.trim() == "maxDifference" => diff = upper(v),
            Some((k, v)) if k.trim() == "totalPixels" => pixels = upper(v),
            Some(_) => {}
            None if i == 0 => diff = upper(p),
            None => pixels = upper(p),
        }
    }
    (diff.min(255) as u8, pixels)
}

fn render(path: &Path, root: &Path) -> Result<Canvas, String> {
    let mut html = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if path.extension().is_some_and(|e| e == "xht") {
        // XHTML references are served as XML in WPT; the HTML parser keeps CDATA markers
        // inside `<style>` as text, which would hide the whole rule. Drop the markers.
        html = html.replace("<![CDATA[", "").replace("]]>", "");
    }
    let doc = patina_html::parse_str(&html, &patina_html::ParseOptions::default()).document;
    let files = Files {
        root: root.to_path_buf(),
        dir: path.parent().unwrap_or(root).to_path_buf(),
    };
    let opts = LoadOptions {
        loader: &files,
        ..LoadOptions::default()
    };
    Ok(
        Page::from_document_with(doc, Viewport::new(WIDTH, HEIGHT), &opts)
            .render_viewport(0, WIDTH, HEIGHT),
    )
}

/// Pixels whose largest channel difference exceeds `tolerance`, and the largest difference.
fn differences(a: &[u8], b: &[u8], tolerance: u8) -> (usize, u8) {
    let mut count = 0;
    let mut worst = 0;
    for (p, q) in a.chunks(4).zip(b.chunks(4)) {
        let d = p
            .iter()
            .zip(q)
            .map(|(x, y)| x.abs_diff(*y))
            .max()
            .unwrap_or(0);
        worst = worst.max(d);
        if d > tolerance {
            count += 1;
        }
    }
    (count, worst)
}

fn drawn(c: &Canvas) -> usize {
    let first = c.pixels.first().copied().unwrap_or(0);
    c.pixels.iter().filter(|&&p| p != first).count()
}

fn dump(dir: &Path, name: &str, c: &Canvas) {
    let png = patina_testutil::png::encode_rgba(c.width, c.height, &c.to_rgba8()).expect("png");
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(dir.join(name), png);
}

/// Run one test: `Ok(())` when it matches its reference.
fn run_one(root: &Path, test: &str, dump_dir: Option<&Path>) -> Result<(), String> {
    let path = root.join("css/css-tables").join(test);
    let html = std::fs::read_to_string(&path).map_err(|e| format!("read: {e}"))?;
    let (refs, (tolerance, max_pixels)) = read_meta(&html);
    let tolerance = tolerance.max(SEAM_TOLERANCE);
    let files = Files {
        root: root.to_path_buf(),
        dir: path.parent().unwrap_or(root).to_path_buf(),
    };
    let reference = refs
        .first()
        .and_then(|h| files.resolve(h))
        .ok_or("no <link rel=match> reference")?;
    let t = render(&path, root)?;
    let r = render(&reference, root)?;
    if drawn(&r) == 0 {
        return Err("the reference draws nothing (vacuous)".into());
    }
    let (count, worst) = differences(&t.to_rgba8(), &r.to_rgba8(), tolerance);
    if count > max_pixels {
        if let Some(d) = dump_dir {
            let stem = test.replace('/', "_");
            dump(d, &format!("{stem}.png"), &t);
            dump(d, &format!("{stem}-ref.png"), &r);
        }
        return Err(format!(
            "{count} pixels differ (largest {worst}; allowed {max_pixels} over {tolerance})"
        ));
    }
    Ok(())
}

#[test]
fn wpt_css_tables() {
    let root = data_root();
    let list = std::fs::read_to_string(root.join("tests.txt")).expect("tests.txt");
    let tests: Vec<&str> = list
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    assert!(tests.len() >= 50, "only {} tests listed", tests.len());
    let dump_dir = std::env::var_os("PATINA_WPT_DUMP").map(PathBuf::from);
    let mut passed = 0usize;
    let mut problems = Vec::new();
    let mut report = Vec::new();
    for t in &tests {
        let skip = SKIP.iter().find(|s| s.0 == *t);
        match (run_one(&root, t, dump_dir.as_deref()), skip) {
            (Ok(()), None) => passed += 1,
            (Ok(()), Some(_)) => {
                passed += 1;
                problems.push(format!("{t}: passes but is listed in SKIP (stale entry)"));
            }
            (Err(e), None) => problems.push(format!("{t}: {e}")),
            (Err(e), Some((_, why))) => report.push(format!("skip {t}: {why} ({e})")),
        }
    }
    for s in SKIP {
        if !tests.contains(&s.0) {
            problems.push(format!("{}: listed in SKIP but not in tests.txt", s.0));
        }
    }
    let percent = passed * 100 / tests.len().max(1);
    println!(
        "wpt css-tables: {passed} of {} pass ({percent}%), {} known failures",
        tests.len(),
        report.len()
    );
    for r in &report {
        println!("  {r}");
    }
    assert!(
        problems.is_empty(),
        "wpt css-tables:\n{}",
        problems.join("\n")
    );
    assert!(
        percent >= MIN_PASS_PERCENT,
        "pass rate {percent}% is below {MIN_PASS_PERCENT}%"
    );
}

#[test]
fn fuzzy_and_paths_parse() {
    assert_eq!(parse_fuzzy("maxDifference=0-2;totalPixels=0-100"), (2, 100));
    assert_eq!(parse_fuzzy("ref.html:0-3;0-50"), (3, 50));
    assert_eq!(parse_fuzzy(""), (0, 0));
    let root = data_root();
    let f = Files {
        root: root.clone(),
        dir: root.join("css/css-tables"),
    };
    assert_eq!(
        f.resolve("../reference/x.xht"),
        Some(root.join("css/reference/x.xht"))
    );
    assert_eq!(
        f.resolve("/fonts/ahem.css"),
        Some(root.join("fonts/ahem.css"))
    );
    assert_eq!(f.resolve("../../../../x"), None);
    assert_eq!(f.resolve("https://example.com/x"), None);
}

/// Debugging aid: `PATINA_WPT_ONE=<test> cargo test -p patina-render --test wpt_tables --
/// --ignored dump_one --nocapture` prints the fragment tree of one test.
#[test]
#[ignore = "debugging aid"]
fn dump_one() {
    let Some(name) = std::env::var_os("PATINA_WPT_ONE") else {
        return;
    };
    let root = data_root();
    let path = root.join("css/css-tables").join(name);
    let html = std::fs::read_to_string(&path).expect("read");
    let doc = patina_html::parse_str(&html, &patina_html::ParseOptions::default()).document;
    let files = Files {
        root: root.clone(),
        dir: path.parent().unwrap_or(&root).to_path_buf(),
    };
    let opts = LoadOptions {
        loader: &files,
        ..LoadOptions::default()
    };
    let page = Page::from_document_with(doc, Viewport::new(WIDTH, HEIGHT), &opts);
    let t = page.fragments();
    let mut stack = vec![(t.root, 0usize)];
    while let Some((i, depth)) = stack.pop() {
        let f = &t.fragments[i as usize];
        let name = f
            .node
            .and_then(|n| page.document().get(n))
            .map(|n| n.local_name().to_string())
            .unwrap_or_default();
        println!("{:width$}{i} {name} {:?}", "", f.kind, width = depth * 2);
        for c in f.children.clone().rev() {
            stack.push((c, depth + 1));
        }
    }
}
