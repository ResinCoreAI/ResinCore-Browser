//! Depth, limits, caching and output-field tests (phase-2 design §7, §12, §13).

mod common;

use std::cell::Cell;
use std::time::Instant;

use resincore_common::{Atom, atoms};
use resincore_dom::{Document, Namespace, NodeId};
use resincore_layout::fixtures::{FixtureStyles, MonoShaper, SimpleBreaker};
use resincore_layout::{
    BreakKind, FontId, FontMetrics, FontQuery, FragmentKind, GlyphRun, LayoutError, LayoutInput,
    LayoutLimits, LayoutState, LineBreakOptions, LineBreaker, PX, Shaper, layout, relayout_width,
};

/// Run `f` on a thread with a small stack: recursion over input depth would overflow it.
fn small_stack<F: FnOnce() + Send + 'static>(f: F) {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(f)
        .expect("spawn")
        .join()
        .expect("layout thread panicked (stack overflow or panic)");
}

fn el(doc: &mut Document, parent: NodeId, name: Atom, style: &str) -> NodeId {
    let e = doc.create_element(Namespace::Html, name).expect("element");
    if !style.is_empty() {
        doc.set_attribute(e, Namespace::None, atoms::STYLE, style)
            .expect("attribute");
    }
    doc.append_child(parent, e).expect("append");
    e
}

fn text(doc: &mut Document, parent: NodeId, data: &str) {
    let t = doc.create_text(data).expect("text");
    doc.append_child(parent, t).expect("append");
}

/// `<html><body>` then `depth` nested elements; `level(i)` gives the tag and style of level
/// `i`; each level gets a short text when `with_text`.
fn deep_doc(
    depth: usize,
    with_text: bool,
    level: impl Fn(usize) -> (Atom, &'static str),
) -> Document {
    let mut doc = Document::new();
    let root = doc.root();
    let html = el(&mut doc, root, atoms::HTML, "");
    let mut cur = el(&mut doc, html, atoms::BODY, "");
    for i in 0..depth {
        let (name, style) = level(i);
        cur = el(&mut doc, cur, name, style);
        if with_text {
            text(&mut doc, cur, "ab ");
        }
    }
    text(&mut doc, cur, "deepest text");
    doc
}

fn lay_with(
    doc: &Document,
    width_px: i32,
    limits: &LayoutLimits,
) -> resincore_layout::FragmentTree {
    let styles = FixtureStyles::new(doc);
    let input = LayoutInput {
        doc,
        styles: &styles,
        fonts: &MonoShaper::default(),
        breaks: &SimpleBreaker,
        viewport_width: width_px * PX,
        viewport_height: 600 * PX,
    };
    let tree = layout(&input, limits).expect("layout");
    if let Err(e) = tree.validate() {
        panic!("invalid tree: {e}");
    }
    tree
}

const DEEP: usize = 10_000;

/// The depth variants: (name, with text, level function).
type Level = fn(usize) -> (Atom, &'static str);
const VARIANTS: &[(&str, bool, Level)] = &[
    ("blocks", false, |_| (atoms::DIV, "")),
    ("blocks-text", true, |_| (atoms::DIV, "padding-left:1px")),
    ("spans", true, |_| (atoms::SPAN, "")),
    ("spans-padding", false, |_| (atoms::SPAN, "padding:0 1px")),
    ("floats", false, |_| (atoms::DIV, "float:left")),
    ("floats-text", true, |i| {
        (
            atoms::DIV,
            if i % 2 == 0 {
                "float:left"
            } else {
                "float:right"
            },
        )
    }),
    ("abspos", false, |_| {
        (atoms::DIV, "position:absolute;left:1px;top:1px")
    }),
    ("relative", true, |_| {
        (atoms::DIV, "position:relative;left:1px")
    }),
    ("inline-blocks", true, |_| {
        (atoms::SPAN, "display:inline-block")
    }),
    ("lists", true, |i| {
        (if i % 2 == 0 { atoms::UL } else { atoms::LI }, "")
    }),
    ("overflow", false, |_| (atoms::DIV, "overflow:hidden")),
    ("multicol", true, |_| {
        (atoms::DIV, "column-count:2;column-gap:1px")
    }),
    ("multicol-slices", true, |i| {
        (
            atoms::DIV,
            if i == 0 {
                "column-count:3;column-gap:0"
            } else {
                "border-top:1px solid"
            },
        )
    }),
    ("mixed", true, |i| match i % 6 {
        0 => (atoms::DIV, "margin-top:1px"),
        1 => (atoms::SPAN, "padding-left:1px"),
        2 => (atoms::DIV, "float:left;width:50%"),
        3 => (atoms::SPAN, "display:inline-block"),
        4 => (atoms::DIV, "position:absolute"),
        _ => (atoms::DIV, "position:relative;clear:both"),
    }),
];

/// 10,000-deep DOMs, laid out with the default depth limit (deeper content is flattened).
#[test]
fn deep_dom_default_limits() {
    small_stack(|| {
        for &(name, with_text, level) in VARIANTS {
            let doc = deep_doc(DEEP, with_text, level);
            let tree = lay_with(&doc, 800, &LayoutLimits::default());
            assert!(tree.fragments.len() > 1, "{name}: no fragments");
        }
    });
}

/// The same DOMs with the depth limit raised above the depth, so layout really walks
/// 10,000 levels of boxes (frame stack, intrinsic sizes, emission, static positions).
#[test]
fn deep_dom_full_depth() {
    small_stack(|| {
        let limits = LayoutLimits {
            max_depth: 20_000,
            ..LayoutLimits::default()
        };
        for &(name, with_text, level) in VARIANTS {
            let doc = deep_doc(DEEP, with_text, level);
            let t0 = Instant::now();
            let tree = lay_with(&doc, 800, &limits);
            assert!(
                tree.fragments.len() > DEEP,
                "{name}: {} fragments",
                tree.fragments.len()
            );
            eprintln!(
                "deep {name}: {} fragments, {:?}",
                tree.fragments.len(),
                t0.elapsed()
            );
        }
    });
}

/// A 10,000-deep tree parsed from HTML (the parser's own depth handling included).
#[test]
fn deep_html_parsed() {
    small_stack(|| {
        let mut html = String::from("<!DOCTYPE html><body>");
        for _ in 0..DEEP {
            html.push_str("<div>x<span>");
        }
        let l = common::lay(&html, 800);
        assert!(l.tree.fragments.len() > 1);
    });
}

#[test]
fn limit_max_boxes_is_an_error() {
    let doc = deep_doc(100, false, |_| (atoms::DIV, ""));
    let styles = FixtureStyles::new(&doc);
    let input = LayoutInput {
        doc: &doc,
        styles: &styles,
        fonts: &MonoShaper::default(),
        breaks: &SimpleBreaker,
        viewport_width: 800 * PX,
        viewport_height: 600 * PX,
    };
    let limits = LayoutLimits {
        max_boxes: 50,
        ..LayoutLimits::default()
    };
    assert_eq!(
        layout(&input, &limits).err(),
        Some(LayoutError::TooManyBoxes)
    );
    let limits = LayoutLimits {
        max_boxes: 500,
        ..LayoutLimits::default()
    };
    assert!(layout(&input, &limits).is_ok());
}

#[test]
fn limit_max_fragments_truncates() {
    let mut html = String::from("<body>");
    for _ in 0..500 {
        html.push_str("<div><span>a</span> b</div>");
    }
    let doc = common::parse(&html);
    let full = lay_with(&doc, 800, &LayoutLimits::default());
    assert!(!full.truncated);
    assert!(full.fragments.len() > 1000);
    let limits = LayoutLimits {
        max_fragments: 100,
        ..LayoutLimits::default()
    };
    let cut = lay_with(&doc, 800, &limits);
    assert!(cut.truncated);
    assert!(
        cut.fragments.len() <= 100,
        "{} fragments",
        cut.fragments.len()
    );
}

#[test]
fn limit_max_text_bytes_truncates() {
    let mut html = String::from("<body>");
    for _ in 0..100 {
        html.push_str("<p>0123456789 0123456789</p>");
    }
    let doc = common::parse(&html);
    let styles = FixtureStyles::new(&doc);
    let input = LayoutInput {
        doc: &doc,
        styles: &styles,
        fonts: &MonoShaper::default(),
        breaks: &SimpleBreaker,
        viewport_width: 800 * PX,
        viewport_height: 600 * PX,
    };
    let limits = LayoutLimits {
        max_text_bytes: 300,
        ..LayoutLimits::default()
    };
    let mut state = LayoutState::new(&input, &limits).expect("state");
    assert!(state.truncated());
    let tree = state.layout_at(800 * PX);
    assert!(tree.truncated);
    tree.validate().expect("valid");
    let glyphs: usize = tree
        .fragments
        .iter()
        .map(|f| match &f.kind {
            FragmentKind::Text { run, .. } => run.len(),
            _ => 0,
        })
        .sum();
    assert!(glyphs <= 300, "{glyphs} glyphs");
}

#[test]
fn limit_max_depth_flattens() {
    let doc = deep_doc(50, false, |_| (atoms::DIV, "padding-left:1px"));
    let limits = LayoutLimits {
        max_depth: 10,
        ..LayoutLimits::default()
    };
    let tree = lay_with(&doc, 800, &limits);
    // Only about `max_depth` levels of boxes; the text is still laid out.
    let boxes = tree
        .fragments
        .iter()
        .filter(|f| matches!(f.kind, FragmentKind::Box { .. }))
        .count();
    assert!(boxes <= 14, "{boxes} boxes");
    assert!(
        tree.fragments
            .iter()
            .any(|f| matches!(f.kind, FragmentKind::Text { .. }))
    );
}

/// Shaper and breaker that count their calls.
#[derive(Default)]
struct Counting {
    shaper: MonoShaper,
    shapes: Cell<usize>,
    splits: Cell<usize>,
    breaks: Cell<usize>,
}

impl Shaper for Counting {
    fn primary_font(&self, font: &FontQuery) -> FontId {
        self.shaper.primary_font(font)
    }
    fn split_fonts(&self, text: &str, font: &FontQuery, out: &mut Vec<(u32, FontId)>) {
        self.splits.set(self.splits.get() + 1);
        self.shaper.split_fonts(text, font, out);
    }
    fn metrics(&self, font: FontId, size: i32) -> FontMetrics {
        self.shaper.metrics(font, size)
    }
    fn shape(&self, text: &str, font: FontId, size: i32, out: &mut GlyphRun) {
        self.shapes.set(self.shapes.get() + 1);
        self.shaper.shape(text, font, size, out);
    }
}

impl LineBreaker for Counting {
    fn line_breaks(&self, text: &str, opts: &LineBreakOptions, out: &mut Vec<(u32, BreakKind)>) {
        self.breaks.set(self.breaks.get() + 1);
        SimpleBreaker.line_breaks(text, opts, out);
    }
}

/// `relayout_width` never calls the shaper or the break finder (it owns no adapter at all:
/// the state is `'static`), and gives the same tree as a fresh layout.
#[test]
fn relayout_reuses_shaping() {
    let html = "<body><ol><li>one two three</li><li>สวัสดี\u{200B}ครับ</li></ol>\
                <p style=\"text-align:justify\">aaa bbb ccc ddd eee fff ggg</p>\
                <div style=\"float:left;width:30%\">float text here</div><p>after</p>";
    let doc = common::parse(html);
    let styles = FixtureStyles::new(&doc);
    let counting = Counting::default();
    let input = LayoutInput {
        doc: &doc,
        styles: &styles,
        fonts: &counting,
        breaks: &counting,
        viewport_width: 800 * PX,
        viewport_height: 600 * PX,
    };
    let mut state = LayoutState::new(&input, &LayoutLimits::default()).expect("state");
    let built = (
        counting.shapes.get(),
        counting.splits.get(),
        counting.breaks.get(),
    );
    assert!(built.0 > 0 && built.1 > 0 && built.2 > 0, "{built:?}");
    let first = state.layout_at(800 * PX);
    for w in [100, 37, 1200, 800] {
        let _ = relayout_width(&mut state, w * PX);
    }
    let after = (
        counting.shapes.get(),
        counting.splits.get(),
        counting.breaks.get(),
    );
    assert_eq!(built, after, "relayout called an adapter");
    assert!(relayout_width(&mut state, 800 * PX) == first);
    let fresh = layout(&input, &LayoutLimits::default()).expect("layout");
    assert!(fresh == first);
}

/// Decoration fields come from the decorating box and the run's font metrics.
#[test]
fn decoration_fields() {
    let l = common::lay(
        "<body><p style=\"color:#ff0000\"><u>ab</u><s>cd</s>ef</p>",
        800,
    );
    let mut seen = Vec::new();
    for f in &l.tree.fragments {
        if let FragmentKind::Text {
            decoration: d,
            origin,
            ..
        } = &f.kind
        {
            seen.push((origin.x, *d));
        }
    }
    seen.sort_by_key(|e| e.0);
    assert_eq!(seen.len(), 3, "{seen:?}");
    let (u, s, plain) = (seen[0].1, seen[1].1, seen[2].1);
    assert!(u.underline && !u.line_through);
    assert!(s.line_through && !s.underline);
    assert!(!plain.underline && !plain.line_through);
    // Fixture font at 16 px: underline offset 2 px, thickness 1 px, strikeout 4 px up.
    assert_eq!(u.underline_offset, 2 * PX);
    assert_eq!(u.thickness, PX);
    assert_eq!(s.line_through_offset, -4 * PX);
    assert_eq!((u.color.r, u.color.g, u.color.b), (255, 0, 0));
}

/// Box fragments carry their used borders; text fragments their size in px.
#[test]
fn box_and_text_fields() {
    let l = common::lay(
        "<body><div id=a style=\"border:3px solid;border-left-style:none\">x</div>",
        800,
    );
    let i = l.frag_indices("a")[0];
    match &l.tree.fragments[i].kind {
        FragmentKind::Box { border, style, .. } => {
            assert_eq!(
                (border.top, border.right, border.bottom, border.left),
                (3 * PX, 3 * PX, 3 * PX, 0)
            );
            assert!(l.tree.style(*style).is_some());
        }
        k => panic!("{k:?}"),
    }
    let size = l.tree.fragments.iter().find_map(|f| match &f.kind {
        FragmentKind::Text { size_px, .. } => Some(*size_px),
        _ => None,
    });
    assert_eq!(size, Some(16.0));
}

/// A synthetic page of about 3,000 nodes: layout and width relayout times (release build:
/// `cargo test -p resincore-layout --release --test robustness -- --ignored --nocapture timing`).
#[test]
#[ignore]
fn timing_3000_nodes() {
    let mut html = String::from("<!DOCTYPE html><body>");
    let mut nodes = 2;
    let mut k = 0;
    while nodes < 3000 {
        k += 1;
        match k % 5 {
            0 => html.push_str("<div style=\"float:left;width:120px;padding:4px\">float <b>bold</b> text</div>"),
            1 => html.push_str("<p>Lorem ipsum dolor sit amet, <a>consectetur</a> adipiscing elit, sed do eiusmod tempor incididunt ut labore.</p>"),
            2 => html.push_str("<ul><li>first item</li><li>second <i>item</i></li></ul>"),
            3 => html.push_str("<p style=\"text-align:justify\">ภาษาไทย\u{200B}ทดสอบ\u{200B}การ\u{200B}ตัดคำ and some latin words mixed in.</p>"),
            _ => html.push_str("<div style=\"position:relative;margin:4px 0;border:1px solid\"><span style=\"display:inline-block;width:40px\">ib</span> text</div>"),
        }
        nodes += match k % 5 {
            0 => 4,
            1 => 4,
            2 => 7,
            3 => 2,
            _ => 5,
        };
    }
    let doc = common::parse(&html);
    let styles = FixtureStyles::new(&doc);
    let input = LayoutInput {
        doc: &doc,
        styles: &styles,
        fonts: &MonoShaper::default(),
        breaks: &SimpleBreaker,
        viewport_width: 1280 * PX,
        viewport_height: 800 * PX,
    };
    let runs = 20;
    let mut best_full = f64::MAX;
    let mut best_relayout = f64::MAX;
    let mut frags = 0;
    for _ in 0..runs {
        let t0 = Instant::now();
        let mut state = LayoutState::new(&input, &LayoutLimits::default()).expect("state");
        let tree = state.layout_at(1280 * PX);
        best_full = best_full.min(t0.elapsed().as_secs_f64() * 1000.0);
        frags = tree.fragments.len();
        let t1 = Instant::now();
        let _ = relayout_width(&mut state, 900 * PX);
        best_relayout = best_relayout.min(t1.elapsed().as_secs_f64() * 1000.0);
    }
    eprintln!(
        "timing: {} DOM nodes ({} estimated elements), {frags} fragments; full layout best {best_full:.2} ms; relayout_width best {best_relayout:.2} ms (best of {runs})",
        doc.node_count(),
        nodes
    );
}

/// A paragraph longer than one shaping call allows (1.5 MB) is shaped in pieces, not cut.
#[test]
fn long_paragraph_not_truncated() {
    let doc = common::parse(&format!("<body><p>{}</p>", "word ".repeat(300_000)));
    let tree = lay_with(&doc, 800, &LayoutLimits::default());
    assert!(!tree.truncated);
    // 20 words of 40 px per 800 px line, 16 px per line.
    assert_eq!(tree.content_height, 15_000 * 16 * PX);
}

/// Wide inputs (many siblings, long paragraphs, many floats): must finish and stay valid;
/// times are printed to spot quadratic behavior (`--nocapture`).
#[test]
fn wide_inputs() {
    let n = 10_000;
    let variants: Vec<(&str, String)> = vec![
        ("siblings", "<div style=\"height:1px\"></div>".repeat(n)),
        (
            "floats",
            "<div style=\"float:left;width:3px;height:3px\"></div>".repeat(n),
        ),
        (
            "floats-and-text",
            "<div style=\"float:left;width:3px;height:30px\"></div>word ".repeat(n),
        ),
        (
            "abspos",
            "<div style=\"position:absolute;left:1px\">a</div>".repeat(n),
        ),
        (
            "list-items",
            format!("<ul>{}</ul>", "<li>item</li>".repeat(n)),
        ),
        (
            "long-paragraph",
            format!("<p>{}</p>", "word ".repeat(n * 10)),
        ),
        ("long-word", format!("<p>{}</p>", "x".repeat(n * 10))),
        (
            "long-word-break",
            format!(
                "<p style=\"overflow-wrap:anywhere\">{}</p>",
                "x".repeat(n * 10)
            ),
        ),
        (
            "spans",
            format!(
                "<p>{}</p>",
                "<span style=\"padding:0 1px\">ab</span> ".repeat(n)
            ),
        ),
        (
            "inline-blocks",
            format!(
                "<p>{}</p>",
                "<span style=\"display:inline-block;width:5px;height:5px\"></span>".repeat(n)
            ),
        ),
        ("brs", format!("<p>{}</p>", "a<br>".repeat(n))),
        ("pre", format!("<pre>{}</pre>", "line\n".repeat(n))),
    ];
    for (name, body) in variants {
        let doc = common::parse(&format!("<!DOCTYPE html><body>{body}"));
        let t0 = Instant::now();
        let tree = lay_with(&doc, 800, &LayoutLimits::default());
        eprintln!(
            "wide {name}: {} fragments, {:?}",
            tree.fragments.len(),
            t0.elapsed()
        );
        assert!(tree.fragments.len() > 1, "{name}");
    }
}

/// Many lines in many columns, and a zero column width (the largest column count): the
/// column cutting stays linear-ish and bounded.
#[test]
fn multicol_is_bounded() {
    let n = 4000;
    let variants = [
        (
            "count",
            format!(
                "<div style=\"column-count:1000;column-gap:0\">{}</div>",
                "ab ".repeat(n)
            ),
        ),
        (
            "zero-width",
            format!(
                "<div style=\"column-width:0;column-gap:0\">{}</div>",
                "<p>ab</p>".repeat(n)
            ),
        ),
        (
            "fill-auto",
            format!(
                "<div style=\"column-count:2;column-fill:auto;height:1px\">{}</div>",
                "<div>ab<br>cd</div>".repeat(n)
            ),
        ),
    ];
    for (name, body) in variants {
        let doc = common::parse(&format!("<!DOCTYPE html><body>{body}"));
        let t0 = Instant::now();
        let tree = lay_with(&doc, 800, &LayoutLimits::default());
        eprintln!(
            "multicol {name}: {} fragments, {:?}",
            tree.fragments.len(),
            t0.elapsed()
        );
        assert!(tree.validate().is_ok(), "{name}");
        assert!(tree.fragments.len() > 1, "{name}");
    }
}
