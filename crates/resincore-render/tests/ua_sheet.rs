//! `style.ua_parse_at_startup` through the path `open` takes for its first page: loading and
//! painting pages without author CSS parses no CSS (the UA sheet is compiled at build time).
//! One test per binary, so no other test parses sheets at the same time.

use resincore_render::{Page, Viewport};

#[test]
fn pages_without_author_css_parse_no_css() {
    let before = resincore_css::stylesheet_parse_count();
    let mut blank = Page::load("", Viewport::new(1280, 800));
    let _ = blank.render_viewport(0, 1280, 800);
    let mut page = Page::load(
        "<!DOCTYPE html><title>t</title><h1>หัวข้อ</h1><p>no style sheets</p><ul><li>x</li></ul>",
        Viewport::new(1280, 800),
    );
    let _ = page.render_viewport(0, 1280, 800);
    assert_eq!(
        resincore_css::stylesheet_parse_count(),
        before,
        "CSS parsed for pages without style sheets"
    );
    // The counter is live: a page with a <style> moves it.
    let styled = Page::load(
        "<style>p{color:red}</style><p>x</p>",
        Viewport::new(400, 100),
    );
    assert_eq!(styled.stats().sheets, 1);
    assert_eq!(resincore_css::stylesheet_parse_count(), before + 1);
}
