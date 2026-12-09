//! WP-W4: a client-rendered React app as Vite builds it (`tests/data/vite-react`: one module
//! script in `<head>`, React 19 inside) renders through the whole browser and answers input.

use resincore_browser::{BrowserHarness, Command, FakeNet, FakeResponse, Size};

/// The counter button in the window (800 × 600, default chrome).
const BUTTON: (i32, i32) = (45, 195);

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/vite-react");

fn app() -> BrowserHarness {
    let net = FakeNet::new();
    let html = std::fs::read_to_string(format!("{DIR}/index.html")).expect("index.html");
    let js = std::fs::read(format!("{DIR}/assets/index.js")).expect("index.js");
    net.add_html("https://vite.test/", &html);
    net.add(
        "https://vite.test/assets/index.js",
        FakeResponse::file("text/javascript", &js, None),
    );
    let mut h = BrowserHarness::new(Size::new(800, 600), Box::new(net));
    h.command(Command::Navigate("https://vite.test/".into()));
    for _ in 0..20 {
        h.tick(16);
    }
    h
}

#[test]
fn vite_react_app_renders_and_counts() {
    let mut h = app();
    // The effect of the first render set the title.
    assert!(h.title().starts_with("Count 0 "), "{}", h.title());
    let blank = h.frame();
    // The button ("count is 0") sits under the heading, at the left of the page.
    h.click(BUTTON.0, BUTTON.1);
    for _ in 0..5 {
        h.tick(16);
    }
    assert!(h.title().starts_with("Count 1 "), "{}", h.title());
    h.click(BUTTON.0, BUTTON.1);
    for _ in 0..5 {
        h.tick(16);
    }
    assert!(h.title().starts_with("Count 2 "), "{}", h.title());
    // The button's label changed on screen too.
    assert_ne!(blank.pixels, h.frame().pixels);
}
