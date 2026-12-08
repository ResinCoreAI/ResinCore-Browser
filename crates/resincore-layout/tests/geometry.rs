//! Geometry cases: DOM + styles built from HTML with `style=""`, laid out with the fixture
//! adapters (8 px per character at 16 px, line height 16 px, ascent 12 px; Thai font ascent
//! 16 px, descent 8 px), checked against values derived by hand from CSS 2.1.
//!
//! Assertion language (all values in px, `_` = any):
//!
//! - `a = x y w h` — border box of the first fragment of `#a`; `a#2 = …` the third one.
//! - `a.count = n` — number of box fragments of `#a` (an inline box has one per line).
//! - `a.lines = n` — distinct text baselines inside `#a`.
//! - `a.line2 = x baseline w` — the second text line: leftmost glyph x, baseline, extent.
//! - `a.clip = x y w h` / `a.clip = none`; `a.marker = x y w h` / `none`.
//! - `a.text = "…"` — glyphs inside `#a`; `height = h` — the document height.
//!
//! Failures that are known are listed with reasons in `tests/geometry-expectations.txt`;
//! a listed case that passes fails the run (stale entry).

mod common;

#[path = "geometry/block.rs"]
mod block;
#[path = "geometry/float.rs"]
mod float;
#[path = "geometry/inline.rs"]
mod inline;
#[path = "geometry/margins.rs"]
mod margins;
#[path = "geometry/misc.rs"]
mod misc;
#[path = "geometry/multicol.rs"]
mod multicol;
#[path = "geometry/position.rs"]
mod position;

/// One case: id, viewport width (px), HTML body, assertions.
pub struct Case {
    /// Unique id (used in the expectations file).
    pub id: &'static str,
    /// Viewport width in px.
    pub width: i32,
    /// Body markup.
    pub html: &'static str,
    /// Assertions (see the module docs).
    pub expect: &'static [&'static str],
}

/// Builds a [`Case`].
#[macro_export]
macro_rules! case {
    ($id:expr, $w:expr, $html:expr, [$($e:expr),* $(,)?]) => {
        $crate::Case { id: $id, width: $w, html: $html, expect: &[$($e),*] }
    };
}

fn all_cases() -> Vec<&'static Case> {
    let mut v: Vec<&'static Case> = Vec::new();
    for set in [
        block::CASES,
        margins::CASES,
        float::CASES,
        position::CASES,
        inline::CASES,
        misc::CASES,
        multicol::CASES,
    ] {
        v.extend(set.iter());
    }
    v
}

fn run_case(c: &Case) -> Option<String> {
    let html = format!("<!DOCTYPE html><html><body>{}</body></html>", c.html);
    let l = common::lay(&html, c.width);
    let mut errs = Vec::new();
    for a in c.expect {
        if let Err(e) = common::check(&l, a) {
            errs.push(e);
        }
    }
    if errs.is_empty() {
        None
    } else {
        Some(format!("{}\n{}", errs.join("\n"), common::describe(&l)))
    }
}

#[test]
fn geometry_cases() {
    let cases = all_cases();
    let mut ids: Vec<&str> = cases.iter().map(|c| c.id).collect();
    ids.sort_unstable();
    let before = ids.len();
    ids.dedup();
    assert_eq!(before, ids.len(), "duplicate case ids");
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/geometry-expectations.txt");
    let exp = resincore_testutil::expect::Expectations::load(&path);
    let mut report = exp.report("layout geometry");
    let mut failed = 0usize;
    for c in &cases {
        let r = run_case(c);
        failed += usize::from(r.is_some());
        report.record(c.id, r);
    }
    let total = cases.len();
    let passed = total - failed;
    eprintln!("geometry: {passed}/{total} passed ({failed} failing)");
    let writing = std::env::var_os("RESINCORE_WRITE_EXPECTATIONS").is_some();
    report.finish();
    if !writing {
        assert!(total >= 300, "need at least 300 cases, have {total}");
        assert!(
            passed * 100 >= total * 95,
            "pass rate below 95%: {passed}/{total}"
        );
    }
}

/// Run one case by id with details (`GEOMETRY_CASE=id cargo test -p resincore-layout one_case`).
#[test]
fn one_case() {
    let Ok(id) = std::env::var("GEOMETRY_CASE") else {
        return;
    };
    for c in all_cases() {
        if c.id == id {
            let html = format!("<!DOCTYPE html><html><body>{}</body></html>", c.html);
            let l = common::lay(&html, c.width);
            eprintln!("{}", common::describe(&l));
            for (i, f) in l.tree.fragments.iter().enumerate() {
                eprintln!(
                    "{i}: {:?} children {:?} node {:?}",
                    f.kind, f.children, f.node
                );
            }
            if let Some(e) = run_case(c) {
                panic!("{e}");
            }
        }
    }
}

fn case_html(c: &Case) -> String {
    format!("<!DOCTYPE html><html><body>{}</body></html>", c.html)
}

/// `relayout_width` from another width gives exactly the tree a fresh layout gives.
#[test]
fn relayout_matches_fresh_layout() {
    use resincore_layout::PX;
    for c in all_cases() {
        let fresh = common::lay(&case_html(c), c.width);
        for other in [1, c.width / 2 + 3, c.width + 137, 4000] {
            let mut l = common::lay(&case_html(c), other);
            let again = resincore_layout::relayout_width(&mut l.state, c.width * PX);
            assert!(
                again == fresh.tree,
                "{}: relayout from {other}px differs",
                c.id
            );
        }
    }
}

/// Every case laid out with hostile adapters (several seeds) gives a valid tree, no panic.
#[test]
fn hostile_adapters_over_corpus() {
    use common::adversarial::{HostileBreaker, HostileShaper, HostileStyles, Rng};
    use resincore_layout::fixtures::{FixtureStyles, MonoShaper, SimpleBreaker};
    use resincore_layout::{LayoutInput, LayoutLimits, LayoutState, PX};
    let (mut built, mut frags) = (0usize, 0usize);
    for c in all_cases() {
        let doc = common::parse(&case_html(c));
        for seed in 1..4u64 {
            let mono = MonoShaper::default();
            let hs = HostileShaper {
                rng: Rng::new(seed * 7919),
            };
            let hb = HostileBreaker {
                rng: Rng::new(seed * 104_729),
            };
            let styles = HostileStyles {
                inner: FixtureStyles::new(&doc),
                rng: Rng::new(seed),
            };
            let plain = FixtureStyles::new(&doc);
            // Each adapter hostile on its own, then all three together.
            let combos: [(
                &dyn resincore_layout::StyleSource,
                &dyn resincore_layout::Shaper,
                &dyn resincore_layout::LineBreaker,
            ); 4] = [
                (&styles, &mono, &SimpleBreaker),
                (&plain, &hs, &SimpleBreaker),
                (&plain, &mono, &hb),
                (&styles, &hs, &hb),
            ];
            for (st, sh, br) in combos {
                let input = LayoutInput {
                    doc: &doc,
                    styles: st,
                    fonts: sh,
                    breaks: br,
                    viewport_width: c.width * PX,
                    viewport_height: 600 * PX,
                };
                let Ok(mut state) = LayoutState::new(&input, &LayoutLimits::default()) else {
                    continue;
                };
                built += 1;
                for w in [c.width * PX, 0, i32::MAX, -5] {
                    let tree = state.layout_at(w);
                    if let Err(e) = tree.validate() {
                        panic!("{} seed {seed}: invalid tree: {e}", c.id);
                    }
                    frags += tree.fragments.len();
                }
            }
        }
    }
    eprintln!("hostile: {built} states, {frags} fragments");
    // Guard against a vacuous pass (every build refused).
    assert!(
        built >= all_cases().len() * 3 * 4 / 2,
        "too few layouts ran: {built}"
    );
}
