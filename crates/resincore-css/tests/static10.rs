//! Style groups on the static-10 pages (phase-2 design §4, §14, gate
//! `style.groups_per_element <= 0.10`): elements with equal computed styles share one
//! interned `ComputedStyle`. Only inline `<style>` sheets are applied (no network).

use resincore_css::{CssLimits, Origin, StyleEngine, Viewport, parse_stylesheet};
use resincore_html::{ByteInput, ParseOptions, parse_bytes};

/// (file, encoding label) from `tests/data/static-10/MANIFEST.toml`.
fn pages() -> Vec<(String, String)> {
    let path = resincore_testutil::data_path("tests/data/static-10/MANIFEST.toml");
    let text = std::fs::read_to_string(path).expect("static-10 MANIFEST.toml");
    let value = |line: &str, key: &str| -> Option<String> {
        let rest = line
            .strip_prefix(key)?
            .trim_start()
            .strip_prefix('=')?
            .trim();
        Some(rest.strip_prefix('"')?.strip_suffix('"')?.to_string())
    };
    let mut out = Vec::new();
    let mut file = None;
    for line in text.lines().map(str::trim) {
        if let Some(f) = value(line, "file") {
            file = Some(f);
        } else if let Some(e) = value(line, "encoding") {
            if let Some(f) = file.take() {
                out.push((f, e));
            }
        }
    }
    out
}

#[test]
fn static10_groups_per_element() {
    let pages = pages();
    assert_eq!(pages.len(), 10, "static-10 manifest");
    let (mut groups, mut elements) = (0usize, 0usize);
    for (file, encoding) in pages {
        let bytes = std::fs::read(resincore_testutil::data_path(&format!(
            "tests/data/static-10/{file}"
        )))
        .expect("static-10 page");
        let input = ByteInput {
            bytes: &bytes,
            override_label: Some(encoding.as_bytes()),
            ..ByteInput::default()
        };
        let doc = parse_bytes(&input, &ParseOptions::default()).document;
        let mut engine = StyleEngine::new(Viewport::from_px(1280, 800));
        let root = doc.get(doc.root()).expect("root");
        for el in root
            .descendants()
            .filter(|n| n.is_element() && n.local_name() == "style")
        {
            let css: String = el.children().filter_map(|c| c.text()).collect();
            let (sheet, _) = parse_stylesheet(&css, Origin::Author, &CssLimits::default());
            engine.add_sheet(sheet);
        }
        let styles = engine.style_document(&doc);
        let ratio = styles.groups_per_element();
        eprintln!(
            "{file}: {} groups / {} elements = {ratio:.3}",
            styles.group_count(),
            styles.element_count()
        );
        assert!(styles.element_count() > 0, "{file}: no elements");
        groups += styles.group_count();
        elements += styles.element_count();
    }
    // Asserted over the whole corpus: the §12 table gives no per-page qualifier for this
    // metric (unlike `layout.static10_ms`, "per page, max"). Per page, en-article.html is
    // about 0.12 (a small page with many em-based sizes); M2.1 should confirm the reading.
    let ratio = groups as f64 / elements as f64;
    eprintln!("static-10 total: {groups} / {elements} = {ratio:.3}");
    assert!(
        ratio <= 0.10,
        "static-10 groups_per_element {ratio:.3} > 0.10"
    );
}
