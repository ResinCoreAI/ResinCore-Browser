//! The two site snapshots of `tests/data/sites` (modern-css design §2) through the whole
//! pipeline with their external style sheets: the page height stays near a mainstream
//! browser's, and the grid, gradient, shadow and rounded-corner styles reach the display list.

use std::path::{Path, PathBuf};

use resincore_html::{ParseOptions, parse_str};
use resincore_paint::Item;
use resincore_render::{LoadOptions, Page, ResourceLoader, Viewport};

/// The snapshots were measured at this width.
const WIDTH: u32 = 1280;

struct Dir(PathBuf);

impl ResourceLoader for Dir {
    fn stylesheet(&self, href: &str) -> Option<String> {
        let rel = href.strip_prefix("./")?;
        if rel.contains("..") || rel.contains(':') {
            return None;
        }
        std::fs::read_to_string(self.0.join(rel)).ok()
    }
}

fn load(name: &str) -> Page {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/sites")
        .join(name);
    let html = std::fs::read_to_string(dir.join("index.html")).expect("snapshot");
    let doc = parse_str(
        &html,
        &ParseOptions {
            scripting: false,
            ..ParseOptions::default()
        },
    )
    .document;
    let loader = Dir(dir);
    let opts = LoadOptions {
        loader: &loader,
        ..LoadOptions::default()
    };
    Page::from_document_with(doc, Viewport::new(WIDTH, 800), &opts)
}

/// Counts of (rounded fills or borders, gradients, shadows) in the whole page's display list.
fn decorations(page: &Page) -> (usize, usize, usize) {
    let list = page.display_list(0, 0);
    let mut n = (0, 0, 0);
    for it in &list.items {
        match it {
            Item::FillRounded { .. } | Item::RoundedBorder { .. } => n.0 += 1,
            Item::Gradient { .. } => n.1 += 1,
            Item::Shadow { .. } => n.2 += 1,
            _ => {}
        }
    }
    n
}

/// `got` is within `pct` percent of `want`.
fn near(got: u32, want: u32, pct: u32) -> bool {
    got.abs_diff(want) * 100 <= want * pct
}

#[test]
fn resincore_ai() {
    let page = load("resincore-ai");
    // A mainstream browser: 10174 px without scripts (web fonts and SVGs missing here).
    let h = page.content_height();
    assert!(near(h, 10174, 10), "height {h}");
    let (rounded, gradients, shadows) = decorations(&page);
    assert!(
        rounded > 0 && gradients > 0 && shadows > 0,
        "{rounded} {gradients} {shadows}"
    );
}

#[test]
fn rscraft() {
    let page = load("rscraft");
    // A mainstream browser: 8559 px without scripts.
    let h = page.content_height();
    assert!(near(h, 8559, 10), "height {h}");
    let (rounded, gradients, shadows) = decorations(&page);
    assert!(
        rounded > 0 && gradients > 0 && shadows > 0,
        "{rounded} {gradients} {shadows}"
    );
}
