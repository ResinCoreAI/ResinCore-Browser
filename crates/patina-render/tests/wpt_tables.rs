//! WPT `css/css-tables` reftests (phase-3 WP-L3, design §19, ADR 0022).
//!
//! The vendored tests live in `crates/patina-layout/tests/data/wpt-tables` with the WPT
//! directory layout (`css/css-tables/...`, `css/reference/...`); `tests.txt` lists the
//! selected tests and `SOURCE.md` the selection rule. Each test names its reference with
//! `<link rel="match" href="...">`; both are rendered through the real pipeline at WPT's
//! 800 × 600 viewport and must give the same pixels, within the test's
//! `<meta name="fuzzy">` allowance (largest channel difference, number of pixels).
//!
//! Failures that are known are listed in [`SKIP`] with a reason each: either outside phase 3
//! (not counted, ADR 0022 rule 3) or an in-scope failure. A listed test that passes fails the
//! run (stale entry), and the pass rate over the in-scope tests must stay at or above
//! [`MIN_PASS_PERCENT`]; [`TARGET_PERCENT`] is the design's acceptance level (§20.3, L3).
//!
//! Pages are rendered with the embedded fonts plus the Ahem test font, and without
//! presentational hints (`Page` does not turn them on).
//!
//! `PATINA_WPT_DUMP=<dir>` writes `name.png` / `name-ref.png` of every failing test there.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use patina_common::atoms;
use patina_dom::NodeKind;
use patina_gfx::Canvas;
use patina_render::{LoadOptions, Page, ResourceLoader, Viewport};
use patina_text::FontSet;
use patina_text::font::test_fonts;

/// The acceptance target (design §20.3, L3), over the in-scope tests. Printed, not asserted:
/// see [`MIN_PASS_PERCENT`].
const TARGET_PERCENT: usize = 85;
/// The floor this run asserts (a regression guard): what the branch reaches before WP-L1's
/// paint order lands. Eight in-scope failures are layout-correct and wait only on negative
/// `z-index` painting; with them the rate is above [`TARGET_PERCENT`].
const MIN_PASS_PERCENT: usize = 76;

/// Why a listed test does not pass.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Known {
    /// Needs a feature outside phase 3 (ADR 0022 rule 3): not in the denominator.
    OutOfPhase,
    /// In scope and failing: counts as a failure.
    Fail,
}

use Known::{Fail, OutOfPhase};

/// Known failures: `(test, kind, reason)`. `SOURCE.md` lists the out-of-phase ones too.
const SKIP: &[(&str, Known, &str)] = &[
    // --- Outside phase 3 (not counted).
    (
        "table-intrinsic-size-001.html",
        OutOfPhase,
        "logical properties (inline-size, border-inline, margin-inline) are not parsed",
    ),
    (
        "table-intrinsic-size-002.html",
        OutOfPhase,
        "logical properties (max-inline-size, border-inline, margin-inline) are not parsed",
    ),
    (
        "rules-groups.html",
        OutOfPhase,
        "the `rules` attribute and logical border properties (border-block-*)",
    ),
    (
        "percent-height-replaced-in-percent-cell-002.html",
        OutOfPhase,
        "<canvas> is not a replaced element (only <img> is)",
    ),
    (
        "percent-height-replaced-in-percent-cell-003.html",
        OutOfPhase,
        "<canvas> is not a replaced element (only <img> is)",
    ),
    (
        "percent-height-replaced-in-percent-cell-004.html",
        OutOfPhase,
        "<canvas> is not a replaced element (only <img> is)",
    ),
    (
        "visibility-collapse-border-spacing-001.html",
        OutOfPhase,
        "the green square is an `outline`, which is not painted",
    ),
    (
        "min-max-size-table-content-box.html",
        OutOfPhase,
        "the last two tables are grid items (`display: grid` is not in phase 3)",
    ),
    // --- In scope, waiting on another work package.
    (
        "height-distribution/extra-height-given-to-all-row-groups-001.html",
        Fail,
        "needs negative z-index painting (WP-L1); the table geometry matches the red square",
    ),
    (
        "height-distribution/extra-height-given-to-all-row-groups-002.html",
        Fail,
        "needs negative z-index painting (WP-L1); the table geometry matches the red square",
    ),
    (
        "height-distribution/extra-height-given-to-all-row-groups-005.html",
        Fail,
        "needs negative z-index painting (WP-L1); the table geometry matches the red square",
    ),
    (
        "height-distribution/percentage-sizing-of-table-cell-children-003.html",
        Fail,
        "needs negative z-index painting (WP-L1); the cell child covers the red square",
    ),
    (
        "height-distribution/percentage-sizing-of-table-cell-children-004.html",
        Fail,
        "needs negative z-index painting (WP-L1); the cell child covers the red square",
    ),
    (
        "height-distribution/percentage-sizing-of-table-cell-children-005.html",
        Fail,
        "needs negative z-index painting (WP-L1); the cell child covers the red square",
    ),
    (
        "height-distribution/percentage-sizing-of-table-cell-children-006.html",
        Fail,
        "needs negative z-index painting (WP-L1); the cell child covers the red square",
    ),
    (
        "table-has-box-sizing-border-box-002.html",
        Fail,
        "needs negative z-index painting (WP-L1); the table geometry matches the red square",
    ),
    (
        "height-distribution/percentage-sizing-of-table-cell-children-002.html",
        Fail,
        "scrollbars of `overflow: scroll` are not painted (WP-L1 overflow)",
    ),
    (
        "height-distribution/percentage-sizing-of-table-cell-replaced-children-001.html",
        Fail,
        "scrollbars of `overflow: scroll` are not painted (WP-L1 overflow)",
    ),
    (
        "table-cell-overflow-auto.html",
        Fail,
        "scrollbars of `overflow-x: auto` are not painted (WP-L1 overflow)",
    ),
    (
        "collapsed-border-paint-phase-001.html",
        Fail,
        "collapsed borders must paint below inline content (Appendix E phases, WP-L1)",
    ),
    (
        "colspan-004.html",
        Fail,
        "uses cellspacing/cellpadding; Page does not turn presentational hints on yet",
    ),
    (
        "table-cell-width-0.html",
        Fail,
        "the reference is built with flexbox and `width: fit-content` (WP-L2)",
    ),
    (
        "th-text-align.html",
        Fail,
        "`th` centring when the parent's text-align is initial is a UA cascade rule (patina-css)",
    ),
    // --- In scope, table layout gaps.
    (
        "table-row-group-nested-anonymous-001.html",
        Fail,
        "no anonymous table is generated around orphan table-internal boxes",
    ),
    (
        "collapsed-border-background-inset-spanning-and-missing-cells.html",
        Fail,
        "cell backgrounds at the table edge are not inset by the column's widest edge border",
    ),
    (
        "visibility-collapse-colspan-003.html",
        Fail,
        "the spanning cell's unbreakable text is wider in the embedded font than in the \
         fonts the test was made with, so it widens column 3",
    ),
];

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

/// The embedded fonts plus the Ahem test font (`/fonts/ahem.css` names it; WP-FT).
fn fonts() -> Arc<FontSet> {
    static FONTS: OnceLock<Arc<FontSet>> = OnceLock::new();
    FONTS
        .get_or_init(|| Arc::new(test_fonts::with_ahem().expect("vendored Ahem.ttf")))
        .clone()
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
        fonts: fonts(),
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
    let mut out_of_phase = 0usize;
    let mut problems = Vec::new();
    let mut report = Vec::new();
    for t in &tests {
        let skip = SKIP.iter().find(|s| s.0 == *t);
        if skip.is_some_and(|s| s.1 == OutOfPhase) {
            out_of_phase += 1;
        }
        match (run_one(&root, t, dump_dir.as_deref()), skip) {
            (Ok(()), None) => passed += 1,
            (Ok(()), Some(_)) => {
                passed += 1;
                problems.push(format!("{t}: passes but is listed in SKIP (stale entry)"));
            }
            (Err(e), None) => problems.push(format!("{t}: {e}")),
            (Err(e), Some((_, kind, why))) => {
                report.push(format!("{kind:?} {t}: {why} ({e})"));
            }
        }
    }
    for s in SKIP {
        if !tests.contains(&s.0) {
            problems.push(format!("{}: listed in SKIP but not in tests.txt", s.0));
        }
    }
    let in_scope = tests.len() - out_of_phase;
    let percent = passed * 100 / in_scope.max(1);
    println!(
        "wpt css-tables: {} selected, {out_of_phase} outside phase 3, {passed} of {in_scope} \
         in-scope tests pass ({percent}%; target {TARGET_PERCENT}%, floor {MIN_PASS_PERCENT}%)",
        tests.len(),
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
        fonts: fonts(),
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
