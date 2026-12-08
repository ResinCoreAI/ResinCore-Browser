//! The user-agent sheet is static data (phase-2 design §4, gate
//! `style.ua_parse_at_startup = 0`): getting it never allocates and styling never parses it.
//! One test per binary so that no other test allocates or parses concurrently.

use resincore_css::{StyleEngine, Viewport, stylesheet_parse_count, ua_stylesheet};
use resincore_html::{ParseOptions, parse_str};
use resincore_testutil::alloc::AllocCounter;

#[global_allocator]
static ALLOC: AllocCounter = AllocCounter::new();

#[test]
fn ua_sheet_is_static_and_never_parsed() {
    ALLOC.count_only_this_thread(); // the harness allocates on other threads
    let doc = parse_str(
        "<!DOCTYPE html><h1>x</h1><p>y</p>",
        &ParseOptions::default(),
    )
    .document;
    let parses = stylesheet_parse_count();
    ALLOC.reset();
    let mut rules = 0;
    for _ in 0..100 {
        rules += ua_stylesheet().rule_count() + ua_stylesheet().declaration_count();
    }
    assert_eq!(ALLOC.snapshot().allocs, 0, "ua_stylesheet() allocated");
    assert!(rules > 100 * 50);
    let mut engine = StyleEngine::new(Viewport::from_px(800, 600));
    let a = engine.style_document(&doc);
    let b = engine.style_document(&doc);
    assert_eq!(a.group_count(), b.group_count());
    assert_eq!(
        stylesheet_parse_count(),
        parses,
        "the UA sheet was parsed at run time"
    );
}
