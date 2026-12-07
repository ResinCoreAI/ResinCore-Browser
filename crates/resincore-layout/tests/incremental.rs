//! Incremental layout (phase-3 design §6.2, §20.3 L4): after every edit of a deterministic
//! pseudo-random sequence (text edits, style toggles, node insertion and removal, image size
//! arrival, width changes), the incremental layout of a long-lived [`LayoutState`] equals a
//! fresh full layout of the same document bit for bit.
//!
//! The corpus is the static-10 pages, the vendored WPT layout fixtures (flexbox, tables,
//! positioned layout; a deterministic sample of the large flexbox suite) and a few small
//! pages written here. Pages are styled with the real cascade and shaped with the real
//! shaper ([`TextShaper`]) over the embedded fonts plus Ahem.
//!
//! Environment (debugging): `RESINCORE_INC_FILTER=<substring>` runs only matching pages,
//! `RESINCORE_INC_STEPS=<n>` sets the number of edits per page, `RESINCORE_INC_LOG=1` prints the
//! edits of the scripted cases with their reuse counters.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use resincore_common::atoms;
use resincore_css::{CssLimits, Origin, StyleEngine, StyleOptions, Styles, parse_stylesheet};
use resincore_dom::{Document, Namespace, NodeId, NodeKind};
use resincore_layout::adapters::{CssStyles, ShapeCache, TextBreaker, TextShaper};
use resincore_layout::{
    FragmentTree, IncrementalStats, LayoutInput, LayoutLimits, LayoutState, PX, ReplacedContent,
    ReplacedSource,
};
use resincore_text::FontSet;

/// Deterministic xorshift64* generator.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }
}

/// Image sizes by element, as an image decoder would report them.
#[derive(Default)]
struct Images(HashMap<NodeId, ReplacedContent>);

impl ReplacedSource for Images {
    fn replaced(&self, node: NodeId) -> Option<ReplacedContent> {
        self.0.get(&node).copied()
    }
}

fn fonts() -> FontSet {
    resincore_text::font::test_fonts::with_ahem().unwrap_or_else(|_| FontSet::with_embedded())
}

/// What an edit asks the layout state to do.
enum Change {
    /// The document changed: restyle, rebuild the box tree, lay out.
    Dom,
    /// Only image sizes changed.
    Images,
    /// Only the viewport size changed.
    Viewport,
}

/// One page under test.
struct Case<'f> {
    name: String,
    doc: Document,
    engine: StyleEngine,
    styles: Styles,
    fonts: &'f FontSet,
    cache: ShapeCache,
    images: Images,
    state: LayoutState,
    width: i32,
    height: i32,
    log: Vec<String>,
    totals: IncrementalStats,
}

fn limits() -> LayoutLimits {
    LayoutLimits::default()
}

impl<'f> Case<'f> {
    fn new(name: String, doc: Document, sheets: &[String], fonts: &'f FontSet) -> Case<'f> {
        let width = 800 * PX;
        let height = 600 * PX;
        let mut engine = StyleEngine::new(resincore_css::Viewport::from_px(800, 600));
        engine.set_options(StyleOptions {
            presentational_hints: true,
            form_controls: true,
        });
        for css in sheets {
            let (sheet, _) = parse_stylesheet(css, Origin::Author, &CssLimits::default());
            engine.add_sheet(sheet);
        }
        let styles = engine.style_document(&doc);
        let cache = ShapeCache::new();
        let images = Images::default();
        let state = {
            let css = CssStyles::new(&styles);
            let shaper = TextShaper::new(fonts)
                .with_families(css.families())
                .with_cache(&cache);
            let breaker = cache.breaker();
            let input = LayoutInput {
                doc: &doc,
                styles: &css,
                fonts: &shaper,
                breaks: &breaker,
                viewport_width: width,
                viewport_height: height,
            };
            LayoutState::new_with_replaced(&input, &images, &limits()).expect("layout state")
        };
        let mut case = Case {
            name,
            doc,
            engine,
            styles,
            fonts,
            cache,
            images,
            state,
            width,
            height,
            log: Vec::new(),
            totals: IncrementalStats::default(),
        };
        let first = case.state.layout_at(width);
        case.check(&first, "initial layout");
        case
    }

    /// A fresh full layout of the current document, styles, images and width.
    fn reference(&self) -> FragmentTree {
        let css = CssStyles::new(&self.styles);
        let shaper = TextShaper::new(self.fonts).with_families(css.families());
        let input = LayoutInput {
            doc: &self.doc,
            styles: &css,
            fonts: &shaper,
            breaks: &TextBreaker,
            viewport_width: self.width,
            viewport_height: self.height,
        };
        let mut fresh =
            LayoutState::new_with_replaced(&input, &self.images, &limits()).expect("layout state");
        fresh.set_incremental(false);
        fresh.layout_at(self.width)
    }

    fn check(&self, got: &FragmentTree, what: &str) {
        let want = self.reference();
        if *got == want {
            return;
        }
        let mut detail = format!(
            "truncated: incremental {} full {}; boxes {}
",
            got.truncated,
            want.truncated,
            self.state.box_count()
        );
        if got.fragments.len() != want.fragments.len() {
            detail.push_str(&format!(
                "fragment count {} != {}\n",
                got.fragments.len(),
                want.fragments.len()
            ));
        }
        if let Some(i) = (0..got.fragments.len().min(want.fragments.len()))
            .find(|&i| got.fragments[i] != want.fragments[i])
        {
            detail.push_str(&format!(
                "first difference at fragment {i}:\n  incremental: {:?}\n  full:        {:?}\n",
                got.fragments[i], want.fragments[i]
            ));
        } else if got.content_height != want.content_height {
            detail.push_str(&format!(
                "content height {} != {}\n",
                got.content_height, want.content_height
            ));
        } else {
            detail.push_str("difference outside the fragments (styles or flags)\n");
        }
        panic!(
            "{}: incremental layout differs from a full layout after {what}\nedits:\n  {}\n{detail}",
            self.name,
            self.log.join("\n  ")
        );
    }

    /// Lay out again after `change` and compare with a full layout.
    fn apply(&mut self, change: Change, what: String) {
        match change {
            Change::Dom => {
                self.styles = self.engine.style_document(&self.doc);
                let css = CssStyles::new(&self.styles);
                let shaper = TextShaper::new(self.fonts)
                    .with_families(css.families())
                    .with_cache(&self.cache);
                let breaker = self.cache.breaker();
                let input = LayoutInput {
                    doc: &self.doc,
                    styles: &css,
                    fonts: &shaper,
                    breaks: &breaker,
                    viewport_width: self.width,
                    viewport_height: self.height,
                };
                self.state
                    .update(&input, &self.images)
                    .expect("layout state update");
            }
            Change::Images => {
                self.state.set_replaced(&self.images);
            }
            Change::Viewport => self.state.set_viewport_height(self.height),
        }
        let got = self.state.layout_at(self.width);
        let s = self.state.incremental_stats();
        self.totals.boxes_laid_out += s.boxes_laid_out;
        self.totals.subtrees_reused += s.subtrees_reused;
        self.totals.boxes_reused += s.boxes_reused;
        self.log.push(format!(
            "{what} [laid out {}, reused {} subtrees / {} boxes]",
            s.boxes_laid_out, s.subtrees_reused, s.boxes_reused
        ));
        self.check(&got, &what);
    }

    fn body(&self) -> Option<NodeId> {
        let html = self.doc.document_element()?;
        html.children()
            .find(|n| n.kind() == NodeKind::Element && n.name() == atoms::BODY)
            .map(|n| n.id())
            .or(Some(html.id()))
    }

    /// Elements and text nodes under `<body>` (not inside `<style>` / `<script>`).
    fn nodes(&self) -> (Vec<NodeId>, Vec<NodeId>) {
        let mut elements = Vec::new();
        let mut texts = Vec::new();
        let Some(body) = self.body().and_then(|b| self.doc.get(b)) else {
            return (elements, texts);
        };
        for n in body.descendants() {
            let in_raw = n
                .parent()
                .is_some_and(|p| matches!(p.local_name(), "style" | "script" | "template"));
            match n.kind() {
                NodeKind::Element if !matches!(n.local_name(), "style" | "script") => {
                    elements.push(n.id())
                }
                NodeKind::Text if !in_raw => texts.push(n.id()),
                _ => {}
            }
        }
        (elements, texts)
    }

    fn images_in_doc(&self) -> Vec<NodeId> {
        let Some(root) = self.doc.get(self.doc.root()) else {
            return Vec::new();
        };
        root.descendants()
            .filter(|n| n.kind() == NodeKind::Element && n.name() == atoms::IMG)
            .map(|n| n.id())
            .collect()
    }

    /// One pseudo-random edit, then the check.
    fn edit(&mut self, rng: &mut Rng) {
        let (elements, texts) = self.nodes();
        match rng.below(12) {
            0..=2 if !texts.is_empty() => {
                let t = texts[rng.below(texts.len())];
                let old = self
                    .doc
                    .get(t)
                    .and_then(|n| n.text())
                    .unwrap_or("")
                    .to_owned();
                let new = match rng.below(6) {
                    0 => format!("{old} more words here"),
                    1 => {
                        let cut = old.char_indices().nth(old.chars().count() / 2);
                        old[..cut.map_or(old.len(), |c| c.0)].to_owned()
                    }
                    2 => "   ".to_owned(),
                    3 => "สวัสดีครับ ภาษาไทยทดสอบการตัดคำ".to_owned(),
                    4 => "Supercalifragilisticexpialidocious_without_breaks".to_owned(),
                    _ => format!("x{old}"),
                };
                self.doc.set_text(t, &new).expect("set text");
                self.apply(Change::Dom, format!("text {t:?} -> {:?}", trunc(&new)));
            }
            3..=4 if !elements.is_empty() => {
                let el = elements[rng.below(elements.len())];
                const STYLES: &[&str] = &[
                    "display:none",
                    "float:left;width:40px;height:20px",
                    "float:right",
                    "position:absolute;top:5px;left:7px",
                    "position:relative;left:3px;top:-2px",
                    "position:fixed;bottom:0",
                    "position:sticky;top:0",
                    "color:red",
                    "font-size:23px",
                    "margin:7px 3px;padding:2px",
                    "display:inline-block;width:30%",
                    "display:block",
                    "display:flex",
                    "display:table-cell",
                    "width:120px",
                    "overflow:hidden;height:30px",
                    "clear:both",
                    "white-space:pre",
                    "font-weight:bold;font-style:italic",
                    "line-height:3",
                    // Intrinsic size keywords (WP-L2b): resolved into styles of their own.
                    "width:max-content",
                    "width:min-content;padding:3px",
                    "display:flex;max-width:min-content",
                    "min-width:max-content;box-sizing:border-box;border:2px solid",
                ];
                if rng.below(4) == 0 {
                    let _ = self.doc.remove_attribute(el, Namespace::None, atoms::STYLE);
                    self.apply(Change::Dom, format!("remove style of {el:?}"));
                } else {
                    let s = STYLES[rng.below(STYLES.len())];
                    self.doc
                        .set_attribute(el, Namespace::None, atoms::STYLE, s)
                        .expect("set style");
                    self.apply(Change::Dom, format!("style {el:?} = {s:?}"));
                }
            }
            5..=6 => {
                let Some(body) = self.body() else { return };
                let parent = if elements.is_empty() || rng.below(5) == 0 {
                    body
                } else {
                    elements[rng.below(elements.len())]
                };
                let kids: Vec<NodeId> = self
                    .doc
                    .get(parent)
                    .map(|p| p.children().map(|c| c.id()).collect())
                    .unwrap_or_default();
                let before = if kids.is_empty() {
                    None
                } else {
                    kids.get(rng.below(kids.len() + 1)).copied()
                };
                let (name, text) = match rng.below(7) {
                    0 => (atoms::P, Some("Inserted paragraph with a few words.")),
                    1 => (atoms::SPAN, Some("inline")),
                    2 => (atoms::DIV, Some("block")),
                    3 => (atoms::LI, Some("item")),
                    4 => (atoms::IMG, None),
                    5 => (atoms::BR, None),
                    _ => (atoms::B, Some("ทดสอบ")),
                };
                let el = self
                    .doc
                    .create_element(Namespace::Html, name)
                    .expect("create element");
                if let Some(text) = text {
                    let t = self.doc.create_text(text).expect("create text");
                    self.doc.append_child(el, t).expect("append text");
                }
                if name == atoms::IMG && rng.below(2) == 0 {
                    let _ = self
                        .doc
                        .set_attribute(el, Namespace::None, atoms::WIDTH, "48");
                }
                self.doc
                    .insert_before(parent, el, before)
                    .expect("insert element");
                self.apply(Change::Dom, format!("insert {el:?} into {parent:?}"));
            }
            7 if elements.len() > 1 => {
                let el = elements[rng.below(elements.len())];
                self.doc.detach(el).expect("detach");
                self.apply(Change::Dom, format!("remove {el:?}"));
            }
            8..=9 => {
                let imgs = self.images_in_doc();
                if imgs.is_empty() {
                    return;
                }
                let img = imgs[rng.below(imgs.len())];
                if rng.below(5) == 0 {
                    self.images.0.remove(&img);
                } else {
                    let w = (8 + rng.below(300)) as i32 * PX;
                    let h = (8 + rng.below(200)) as i32 * PX;
                    self.images.0.insert(
                        img,
                        ReplacedContent {
                            intrinsic: Some((w, h)),
                            ratio: Some((w as u32, h as u32)),
                        },
                    );
                }
                self.apply(Change::Images, format!("image size of {img:?}"));
            }
            10 => {
                const WIDTHS: &[i32] = &[320, 481, 800, 1024, 1280];
                self.width = WIDTHS[rng.below(WIDTHS.len())] * PX;
                if rng.below(3) == 0 {
                    self.height = (200 + rng.below(800)) as i32 * PX;
                }
                self.apply(
                    Change::Viewport,
                    format!("viewport {}x{}", self.width / PX, self.height / PX),
                );
            }
            _ => {
                // No change at all: everything is reused.
                self.apply(Change::Dom, "restyle without change".to_owned());
            }
        }
    }
}

fn trunc(s: &str) -> String {
    s.chars().take(24).collect()
}

/// Author style sheets of `doc`: `<style>` text and `<link rel=stylesheet>` files resolved
/// against `dir` (absolute paths against `root`), read only inside `root`.
fn sheets(doc: &Document, dir: &Path, root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let Some(top) = doc.get(doc.root()) else {
        return out;
    };
    for n in top.descendants() {
        if n.kind() != NodeKind::Element {
            continue;
        }
        match n.local_name() {
            "style" => {
                let text: String = n.children().filter_map(|c| c.text()).collect();
                out.push(text);
            }
            "link" => {
                let rel = n.attr(atoms::REL).unwrap_or("").to_ascii_lowercase();
                let Some(href) = n.attr(atoms::HREF) else {
                    continue;
                };
                if !rel.split_ascii_whitespace().any(|t| t == "stylesheet") {
                    continue;
                }
                let path = match href.strip_prefix('/') {
                    Some(abs) => root.join(abs),
                    None => dir.join(href),
                };
                if let Ok(text) = std::fs::read_to_string(&path) {
                    out.push(text);
                }
            }
            _ => {}
        }
    }
    out
}

fn steps(default: usize) -> usize {
    std::env::var("RESINCORE_INC_STEPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn selected(name: &str) -> bool {
    std::env::var("RESINCORE_INC_FILTER").map_or(true, |f| name.contains(&f))
}

/// Run `n` edits on a page; returns the summed counters.
fn run_case(
    name: String,
    doc: Document,
    sheets: &[String],
    fonts: &FontSet,
    seed: u64,
    n: usize,
) -> IncrementalStats {
    let mut case = Case::new(name, doc, sheets, fonts);
    let mut rng = Rng::new(seed);
    for _ in 0..n {
        case.edit(&mut rng);
    }
    case.totals
}

fn seed_of(name: &str) -> u64 {
    name.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    })
}

fn workspace() -> PathBuf {
    resincore_testutil::workspace_root()
}

/// `(file, encoding label)` of every static-10 page.
fn static10() -> Vec<(String, String)> {
    let manifest = std::fs::read_to_string(workspace().join("tests/data/static-10/MANIFEST.toml"))
        .expect("static-10 manifest");
    let mut out = Vec::new();
    let mut file = None;
    for line in manifest.lines().map(str::trim) {
        let value = |key: &str| {
            line.strip_prefix(key)
                .map(str::trim_start)
                .and_then(|r| r.strip_prefix('='))
                .map(|r| r.trim().trim_matches('"').to_owned())
        };
        if let Some(f) = value("file") {
            file = Some(f);
        } else if let Some(e) = value("encoding") {
            if let Some(f) = file.take() {
                out.push((f, e));
            }
        }
    }
    out
}

fn parse_bytes(bytes: &[u8], label: &str) -> Document {
    resincore_html::parse_bytes(
        &resincore_html::ByteInput {
            bytes,
            override_label: None,
            transport_label: Some(label.as_bytes()),
            host: None,
            locale: None,
        },
        &resincore_html::ParseOptions::default(),
    )
    .document
}

#[test]
fn static10_pages_incremental_equals_full() {
    let fonts = fonts();
    let pages = static10();
    assert_eq!(pages.len(), 10, "static-10 manifest");
    for (file, label) in pages {
        let name = format!("static-10/{file}");
        if !selected(&name) {
            continue;
        }
        let dir = workspace().join("tests/data/static-10");
        let bytes = std::fs::read(dir.join(&file)).expect("static-10 page");
        let doc = parse_bytes(&bytes, &label);
        let css = sheets(&doc, &dir, &dir);
        let totals = run_case(name.clone(), doc, &css, &fonts, seed_of(&name), steps(10));
        assert!(
            totals.subtrees_reused > 0,
            "{name}: no subtree was reused over the edits"
        );
    }
}

/// Every HTML file under `dir`, sorted.
fn html_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p
                .extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| matches!(x, "html" | "htm"))
            {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

fn wpt(suite: &str, every: usize) {
    let fonts = fonts();
    let root = workspace()
        .join("crates/resincore-layout/tests/data")
        .join(suite);
    let files = html_files(&root.join("css"));
    assert!(!files.is_empty(), "{suite}: no fixtures");
    let mut reused = 0;
    let mut ran = 0;
    for (i, path) in files.iter().enumerate() {
        if i % every != 0 {
            continue;
        }
        let rel = path.strip_prefix(&root).unwrap_or(path);
        let name = format!("{suite}/{}", rel.display()).replace('\\', "/");
        if !selected(&name) {
            continue;
        }
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let doc = parse_bytes(&bytes, "UTF-8");
        let dir = path.parent().unwrap_or(&root);
        let css = sheets(&doc, dir, &root);
        let totals = run_case(name.clone(), doc, &css, &fonts, seed_of(&name), steps(6));
        reused += totals.subtrees_reused;
        ran += 1;
    }
    if ran > 0 {
        assert!(
            reused > 0,
            "{suite}: no subtree was reused over {ran} pages"
        );
    }
}

#[test]
fn wpt_flexbox_incremental_equals_full() {
    // A deterministic sample: every 8th of ~1,500 files.
    wpt("wpt-flexbox", 8);
}

#[test]
fn wpt_tables_incremental_equals_full() {
    wpt("wpt-tables", 1);
}

#[test]
fn wpt_position_incremental_equals_full() {
    wpt("wpt-position", 1);
}

/// Deeply nested flex containers whose second layouts exhaust the flex budget: a subtree
/// may be reused only if no budget check inside it could have gone the other way.
#[test]
fn exhausted_flex_budget_incremental_equals_full() {
    let fonts = fonts();
    // (depth, inline boxes per level): small pages run out of frame steps, large ones run
    // out of flex budget first.
    for (depth, wide) in [(12usize, 0usize), (24, 0), (10, 40), (14, 60)] {
        let mut html = String::from("<body style='margin:0'>");
        for i in 0..depth {
            let dir = if i % 2 == 0 { "row" } else { "column" };
            let words = "<b>w</b> ".repeat(wide);
            html.push_str(&format!(
                "<div style='display:flex;flex-direction:{dir};align-items:stretch'>\
                 <div style='flex:1'>level {i} text that wraps {words}</div><div style='flex:1'>"
            ));
        }
        html.push_str("<p>innermost</p>");
        for _ in 0..depth {
            html.push_str("</div></div>");
        }
        html.push_str("<p>after</p></body>");
        let name = format!("flex-budget/{depth}x{wide}");
        if !selected(&name) {
            continue;
        }
        let doc =
            resincore_html::parse_str(&html, &resincore_html::ParseOptions::default()).document;
        run_case(name.clone(), doc, &[], &fonts, seed_of(&name), steps(16));
    }
}

/// The flex benchmark page: nested flex containers, where the flex second-layout budget is
/// charged inside reused subtrees.
#[test]
fn flex_static_page_incremental_equals_full() {
    let name = "flex-static.html".to_owned();
    if !selected(&name) {
        return;
    }
    let fonts = fonts();
    let dir = workspace().join("crates/resincore-layout/tests/data");
    let bytes = std::fs::read(dir.join(&name)).expect("flex-static.html");
    let doc = parse_bytes(&bytes, "UTF-8");
    let css = sheets(&doc, &dir, &dir);
    let totals = run_case(name.clone(), doc, &css, &fonts, seed_of(&name), steps(12));
    assert!(totals.subtrees_reused > 0, "{name}: nothing was reused");
}

/// Small pages that stress the frame-boundary couplings: floats across blocks, markers,
/// absolutely positioned boxes escaping their parents, sticky boxes, flex and tables.
const HANDWRITTEN: &[&str] = &[
    "<style>.f{float:left;width:60px;height:45px}</style><div><div class=f></div><p>one two three four five six seven</p><p>alpha beta gamma</p></div><div><p>after</p></div>",
    "<ul><li>first<li><p>block</p>second<li>third <b>bold</b></ul><ol start=3><li>x<li>y</ol>",
    "<div style='position:relative'><div><span style='position:absolute;top:3px;right:0'>abs</span>text</div><p>para</p></div><div style='position:fixed;top:0'>fixed</div>",
    "<div style='height:2000px'><div style='position:sticky;top:10px'>sticky</div><p>a</p><p>b</p></div>",
    "<div style='display:flex;flex-wrap:wrap'><div style='flex:1'>one</div><div style='flex:2'>two two</div><div style='width:200px'>three</div><p>four</p></div>",
    "<table border=1><tr><td>a<td>b b b<tr><td colspan=2>c</table><p>after the table</p>",
    "<p>text <img width=20 height=10> more text <img> end</p><div><img style='width:50%'></div>",
    "<div style='overflow:hidden;height:40px'><p>clipped one</p><p>clipped two</p></div><p style='float:right;width:30%'>float</p><p>flow</p>",
    "<div style='column-count:2'><p>col</p></div><div style='display:inline-block;width:50px'>ib</div> tail",
    "<p>สวัสดีครับ ภาษาไทยทดสอบการตัดคำ ภาษาไทยทดสอบการตัดคำ</p><p dir=rtl>abc</p><pre>  pre\n  formatted</pre>",
];

#[test]
fn handwritten_pages_incremental_equals_full() {
    let fonts = fonts();
    let mut reused = 0;
    for (i, html) in HANDWRITTEN.iter().enumerate() {
        let name = format!("handwritten/{i}");
        if !selected(&name) {
            continue;
        }
        for round in 0..4u64 {
            let doc =
                resincore_html::parse_str(html, &resincore_html::ParseOptions::default()).document;
            let css = sheets(&doc, Path::new("."), Path::new("."));
            let totals = run_case(
                format!("{name}#{round}"),
                doc,
                &css,
                &fonts,
                seed_of(&name) ^ round,
                steps(12),
            );
            reused += totals.subtrees_reused;
        }
    }
    assert!(reused > 0, "no subtree was reused");
}

/// The id of the paragraph with the most text in `doc`, and its first text node.
fn longest_paragraph(doc: &Document) -> Option<NodeId> {
    let root = doc.get(doc.root())?;
    root.descendants()
        .filter(|n| n.kind() == NodeKind::Element && n.name() == atoms::P)
        .filter_map(|p| {
            let t = p.children().find(|c| c.kind() == NodeKind::Text)?;
            Some((t.text().map_or(0, str::len), t.id()))
        })
        .max()
        .map(|(_, id)| id)
}

/// §20.3 L4: a single text edit in a static-10 paragraph lays out at most 64 boxes.
#[test]
fn single_text_edit_lays_out_few_boxes() {
    let fonts = fonts();
    for (file, label) in static10() {
        let name = format!("static-10/{file}");
        if !selected(&name) {
            continue;
        }
        let dir = workspace().join("tests/data/static-10");
        let bytes = std::fs::read(dir.join(&file)).expect("static-10 page");
        let doc = parse_bytes(&bytes, &label);
        let css = sheets(&doc, &dir, &dir);
        let mut case = Case::new(name.clone(), doc, &css, &fonts);
        let Some(t) = longest_paragraph(&case.doc) else {
            continue;
        };
        let old = case
            .doc
            .get(t)
            .and_then(|n| n.text())
            .unwrap_or("")
            .to_owned();
        case.doc
            .set_text(t, &format!("{old} edited"))
            .expect("set text");
        case.apply(Change::Dom, "text edit".to_owned());
        let s = case.state.incremental_stats();
        eprintln!(
            "{name}: text edit laid out {} of {} boxes",
            s.boxes_laid_out,
            case.state.box_count()
        );
        assert!(
            s.boxes_laid_out <= 64,
            "{name}: a text edit laid out {} boxes ({} reused subtrees)",
            s.boxes_laid_out,
            s.subtrees_reused
        );
    }
}

/// A scripted edit of [`scripted_edits_incremental_equals_full`].
enum Op {
    /// Set the first text child of element `id`.
    Text(&'static str, &'static str),
    /// Set the `style` attribute of element `id`.
    Style(&'static str, &'static str),
    /// Remove element `id`.
    Remove(&'static str),
    /// Image `id` reports its size (px).
    Image(&'static str, i32, i32),
    /// Lay out at another width (px).
    Width(i32),
    /// Lay out with another viewport height (px).
    Height(i32),
}

fn by_id(doc: &Document, id: &str) -> Option<NodeId> {
    let root = doc.get(doc.root())?;
    root.descendants()
        .find(|n| n.kind() == NodeKind::Element && n.attr(atoms::ID) == Some(id))
        .map(|n| n.id())
}

/// Edits aimed at the couplings between a subtree and its surroundings, which random edits
/// may miss: floats beside moved blocks, list markers, escaping positioned boxes, images.
#[test]
fn scripted_edits_incremental_equals_full() {
    use Op::*;
    let fonts = fonts();
    let cases: &[(&str, &[Op])] = &[
        (
            "<div style='float:left;width:300px;height:40px'></div><p id=a>short</p>\
             <p id=b>one two three four five six seven eight nine ten eleven twelve thirteen \
             fourteen fifteen sixteen seventeen eighteen nineteen twenty twenty-one twenty-two \
             twenty-three twenty-four twenty-five twenty-six twenty-seven twenty-eight</p>\
             <p>tail</p>",
            &[
                Text(
                    "a",
                    "a much longer first paragraph that wraps beside the float and pushes the next one down",
                ),
                Text("a", "short"),
                Width(200),
                Text("a", "x"),
                Width(800),
            ],
        ),
        (
            "<div id=f style='float:right;width:50%;height:60px'></div><div><p id=a>a</p>\
             <div><p>words words words words words words words words</p></div></div>",
            &[
                Style("f", "float:right;width:30%;height:90px"),
                Text(
                    "a",
                    "a b c d e f g h i j k l m n o p q r s t u v w x y z a b c d e f g h",
                ),
                Style("f", "float:left;width:30%;height:20px"),
                Remove("a"),
            ],
        ),
        (
            "<ul><li id=l1><p id=a>first</p></li><li><div><p>nested</p></div></li></ul>",
            &[
                Text("a", "changed"),
                Style("l1", "list-style-position:inside"),
                Remove("a"),
            ],
        ),
        (
            // The marker waits for the first line, inside a clean block.
            "<ol><li><div><span>first line</span></div><p id=a>second</p></li>\
             <li><div><div>deep first line</div></div><p id=b>x</p></li></ol>",
            &[Text("a", "changed text"), Text("b", "y y"), Width(100)],
        ),
        (
            // Geometry that depends on the viewport height.
            "<div style='position:fixed;bottom:0;height:10%'>fixed</div><div style='height:100%'>             <div style='position:absolute;bottom:0'>abs</div><p id=a>x</p></div>",
            &[Height(300), Text("a", "y"), Height(900), Width(500)],
        ),
        (
            "<div style='position:relative'><p id=a>x</p><div>\
             <span id=s style='position:absolute;bottom:0'>abs</span></div></div>",
            &[
                Text("a", "a b c d e f g"),
                Style("s", "position:absolute;top:0"),
                Width(300),
            ],
        ),
        (
            "<p>before <img id=i> after</p><div><img id=j style='float:left'><p>text beside</p>\
             </div><p id=a>end</p>",
            &[
                Image("i", 40, 30),
                Image("j", 100, 100),
                Text("a", "end end"),
                Image("j", 10, 10),
            ],
        ),
    ];
    for (k, (html, ops)) in cases.iter().enumerate() {
        let doc =
            resincore_html::parse_str(html, &resincore_html::ParseOptions::default()).document;
        let mut case = Case::new(format!("scripted/{k}"), doc, &[], &fonts);
        for op in ops.iter() {
            match *op {
                Text(id, t) => {
                    let el = by_id(&case.doc, id).expect("element");
                    let node = case
                        .doc
                        .get(el)
                        .and_then(|n| n.children().find(|c| c.kind() == NodeKind::Text))
                        .map(|n| n.id())
                        .expect("text child");
                    case.doc.set_text(node, t).expect("set text");
                    case.apply(Change::Dom, format!("text #{id}"));
                }
                Style(id, s) => {
                    let el = by_id(&case.doc, id).expect("element");
                    case.doc
                        .set_attribute(el, Namespace::None, atoms::STYLE, s)
                        .expect("set style");
                    case.apply(Change::Dom, format!("style #{id}"));
                }
                Remove(id) => {
                    let el = by_id(&case.doc, id).expect("element");
                    case.doc.detach(el).expect("detach");
                    case.apply(Change::Dom, format!("remove #{id}"));
                }
                Image(id, w, h) => {
                    let el = by_id(&case.doc, id).expect("element");
                    case.images.0.insert(
                        el,
                        ReplacedContent {
                            intrinsic: Some((w * PX, h * PX)),
                            ratio: Some((w as u32, h as u32)),
                        },
                    );
                    case.apply(Change::Images, format!("image #{id}"));
                }
                Width(w) => {
                    case.width = w * PX;
                    case.apply(Change::Viewport, format!("width {w}"));
                }
                Height(h) => {
                    case.height = h * PX;
                    case.apply(Change::Viewport, format!("height {h}"));
                }
            }
        }
        if std::env::var("RESINCORE_INC_LOG").is_ok() {
            eprintln!(
                "{}:
  {}",
                case.name,
                case.log.join(
                    "
  "
                )
            );
        }
        assert!(
            case.totals.subtrees_reused > 0,
            "scripted/{k}: nothing was reused"
        );
    }
}
