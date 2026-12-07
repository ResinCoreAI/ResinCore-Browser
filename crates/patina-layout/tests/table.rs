//! Table layout (CSS 2.1 §17, WP-L3): geometry from HTML laid out with the real cascade
//! (`patina-css`, UA sheet included) and the fixture shaper (8 px per character at 16 px,
//! line height 16 px, ascent 12 px). Expected values are derived by hand from CSS 2.1 §17
//! and, where CSS 2.1 leaves it open, the CSS Tables 3 draft.

use patina_dom::{Document, NodeId, NodeKind};
use patina_layout::adapters::CssStyles;
use patina_layout::fixtures::{MonoShaper, SimpleBreaker};
use patina_layout::{FragmentKind, FragmentTree, LayoutInput, LayoutLimits, PX, Rect};

struct Laid {
    doc: Document,
    tree: FragmentTree,
}

fn lay_with(html: &str, width_px: i32, hints: bool) -> Laid {
    let doc = patina_html::parse_str(html, &patina_html::ParseOptions::default()).document;
    let mut engine =
        patina_css::StyleEngine::new(patina_css::Viewport::from_px(width_px.max(1) as u32, 600));
    engine.set_options(patina_css::StyleOptions {
        presentational_hints: hints,
        form_controls: false,
    });
    let styles = engine.style_document(&doc);
    let css = CssStyles::new(&styles);
    let shaper = MonoShaper::default();
    let input = LayoutInput {
        doc: &doc,
        styles: &css,
        fonts: &shaper,
        breaks: &SimpleBreaker,
        viewport_width: width_px * PX,
        viewport_height: 600 * PX,
    };
    let tree = patina_layout::layout(&input, &LayoutLimits::default()).expect("layout");
    if let Err(e) = tree.validate() {
        panic!("invalid fragment tree: {e}");
    }
    Laid { doc, tree }
}

fn lay(html: &str) -> Laid {
    lay_with(html, 800, false)
}

fn find(doc: &Document, id: &str) -> Option<NodeId> {
    let root = doc.get(doc.root())?;
    root.descendants()
        .find(|n| n.kind() == NodeKind::Element && n.attr(patina_common::atoms::ID) == Some(id))
        .map(|n| n.id())
}

impl Laid {
    /// Border boxes of the box fragments of element `id`, in fragment order.
    fn boxes(&self, id: &str) -> Vec<Rect> {
        let Some(node) = find(&self.doc, id) else {
            return Vec::new();
        };
        self.tree
            .fragments
            .iter()
            .filter(|f| f.node == Some(node))
            .filter_map(|f| match f.kind {
                FragmentKind::Box { border_box, .. } => Some(border_box),
                _ => None,
            })
            .collect()
    }

    /// The rect of `id` in px: `[x, y, w, h]`. For a table, the last fragment (the table
    /// box; the first is its wrapper).
    fn r(&self, id: &str) -> [f64; 4] {
        let b = self.boxes(id);
        let r = b
            .last()
            .copied()
            .unwrap_or_else(|| panic!("no fragment for #{id}"));
        [r.x, r.y, r.width, r.height].map(|v| f64::from(v) / 64.0)
    }

    fn wrapper(&self, id: &str) -> [f64; 4] {
        let b = self.boxes(id);
        let r = b
            .first()
            .copied()
            .unwrap_or_else(|| panic!("no fragment for #{id}"));
        [r.x, r.y, r.width, r.height].map(|v| f64::from(v) / 64.0)
    }

    /// Baselines (px) of the text inside fragment subtree of `id`.
    fn text_y(&self, id: &str) -> Vec<f64> {
        let Some(node) = find(&self.doc, id) else {
            return Vec::new();
        };
        let mut stack: Vec<usize> = self
            .tree
            .fragments
            .iter()
            .enumerate()
            .filter(|(_, f)| f.node == Some(node))
            .map(|(i, _)| i)
            .collect();
        let mut out = Vec::new();
        while let Some(i) = stack.pop() {
            let f = &self.tree.fragments[i];
            if let FragmentKind::Text { origin, .. } = f.kind {
                out.push(f64::from(origin.y) / 64.0);
            }
            stack.extend(f.children.start as usize..f.children.end as usize);
        }
        out.sort_by(f64::total_cmp);
        out.dedup();
        out
    }
}

const BODY: &str = "<!DOCTYPE html><body style=\"margin:0\">";

fn doc(s: &str) -> String {
    format!("{BODY}{s}")
}

#[test]
fn simple_grid_with_spacing() {
    // border-spacing 2px (UA), padding 1px (UA) on cells; "ab" is 16px wide.
    let l = lay(&doc(
        "<table id=t><tr><td id=a>ab</td><td id=b>abcd</td></tr><tr><td id=c>a</td><td id=d></td></tr></table>",
    ));
    // Column 1: 16 + 2 = 18, column 2: 32 + 2 = 34; table = 2 + 18 + 2 + 34 + 2 = 58.
    assert_eq!(l.r("t"), [0.0, 0.0, 58.0, 2.0 + 18.0 + 2.0 + 18.0 + 2.0]);
    assert_eq!(l.r("a"), [2.0, 2.0, 18.0, 18.0]);
    assert_eq!(l.r("b"), [22.0, 2.0, 34.0, 18.0]);
    assert_eq!(l.r("c"), [2.0, 22.0, 18.0, 18.0]);
    assert_eq!(l.r("d"), [22.0, 22.0, 34.0, 18.0]);
}
