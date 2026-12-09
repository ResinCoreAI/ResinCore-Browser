//! `Browser::composite` against a checked-in image (phase-3 design §20.3 BR).
//!
//! The scene: three tabs (one pinned), the active one showing a fixture page drawn by the
//! in-process renderer through tiles, with back enabled. The SHA-256 of the window's pixels
//! (premultiplied `0xAARRGGBB`, little-endian) is pinned in `tests/data/composite-basic.sha256`;
//! `tests/data/composite-basic.png` is the same image for a person to look at. Like pixels-10,
//! the hash pins determinism, not correctness: after an intended change to the chrome or to
//! page rendering, rebless with `RESINCORE_BLESS=1 cargo test -p resincore-browser --test composite`
//! and look at the PNG again.

use resincore_browser::{
    BrowserHarness, CaptionStyle, Command, FakeNet, ShellEvent, Size, Theme, WindowButton,
    WindowState,
};
use resincore_ipc::types::{Modifiers, NamedKey};
use resincore_render::PxRect;

const W: u32 = 800;
const H: u32 = 500;

const FIXTURE: &str = "<title>Fixture page</title>\
<body style='margin:0;background:#ffffff'>\
<div style='background:#1a73e8;color:#ffffff;padding:16px 24px;font-size:22px'>ResinCore compositor</div>\
<div style='margin:24px'>\
<p style='font-size:16px;color:#202124'>Tiles from the renderer, chrome from the browser. ภาษาไทยก็ได้</p>\
<div style='width:180px;height:120px;background:#34a853;display:inline-block'></div>\
<div style='width:180px;height:120px;background:#fbbc04;display:inline-block;margin-left:16px'></div>\
<div style='width:180px;height:120px;background:#ea4335;display:inline-block;margin-left:16px'></div>\
</div>";

fn scene() -> BrowserHarness {
    let net = FakeNet::new();
    net.add_html("https://pinned.test/", "<title>Pinned</title>");
    net.add_html("https://second.test/", "<title>Second tab</title><p>two");
    net.add_html("https://start.test/", "<title>Start</title>");
    net.add_html("https://fixture.test/", FIXTURE);
    let mut h = BrowserHarness::new(Size::new(W, H), Box::new(net));
    h.command(Command::Navigate("pinned.test".into()));
    h.command(Command::OpenInNewTab("second.test".into()));
    h.command(Command::OpenInNewTab("start.test".into()));
    h.command(Command::Navigate("fixture.test".into()));
    let first = h.browser().tabs()[0].id;
    h.command(Command::PinTab {
        tab: first,
        pinned: true,
    });
    // Leave the keyboard in the page so the address bar shows the URL without a caret.
    h.key(NamedKey::Escape, Modifiers::default().0);
    h
}

fn rgba_hash(c: &resincore_gfx::Canvas) -> String {
    let bytes: Vec<u8> = c.pixels.iter().flat_map(|p| p.to_le_bytes()).collect();
    resincore_testutil::sha256::sha256_hex(&bytes)
}

/// Compare the window's pixels with `tests/data/<name>.sha256` (or rewrite it and the PNG
/// with `RESINCORE_BLESS=1`).
fn check_golden(h: &mut BrowserHarness, name: &str) {
    let frame = h.frame();
    let hash = rgba_hash(&frame);
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    let sum = dir.join(format!("{name}.sha256"));
    if std::env::var("RESINCORE_BLESS").is_ok_and(|v| v == "1") {
        std::fs::create_dir_all(&dir).expect("data dir");
        let png = resincore_testutil::png::encode_rgba(W, H, &frame.to_rgba8()).expect("png");
        std::fs::write(dir.join(format!("{name}.png")), png).expect("png");
        std::fs::write(
            &sum,
            format!(
                "{hash}
"
            ),
        )
        .expect("sha256");
        return;
    }
    let expected = std::fs::read_to_string(&sum)
        .unwrap_or_else(|_| panic!("{} is missing: run with RESINCORE_BLESS=1", sum.display()));
    assert_eq!(
        hash,
        expected.trim(),
        "the composited window changed; if intended, rebless and look at {name}.png"
    );
}

#[test]
fn composite_matches_the_reviewed_image() {
    let mut h = scene();
    let tabs = h.browser().tabs();
    assert_eq!(tabs.len(), 3);
    assert!(tabs[0].pinned);
    assert_eq!(tabs[2].title, "Fixture page");
    check_golden(&mut h, "composite-basic");
}

/// The same scene without an OS title bar: the window buttons in the toolbar, the close
/// button under the pointer (`composite-caption`), then maximised (`composite-caption-max`).
#[test]
fn caption_matches_the_reviewed_images() {
    let mut h = scene();
    h.event(ShellEvent::WindowState(WindowState {
        caption: CaptionStyle::Drawn,
        maximized: false,
        ..WindowState::default()
    }));
    h.event(ShellEvent::CaptionHover(Some(WindowButton::Close)));
    check_golden(&mut h, "composite-caption");
    h.event(ShellEvent::WindowState(WindowState {
        caption: CaptionStyle::Drawn,
        maximized: true,
        ..WindowState::default()
    }));
    check_golden(&mut h, "composite-caption-max");
}

/// The same scene in the dark theme (`composite-dark`).
#[test]
fn dark_theme_matches_the_reviewed_image() {
    let mut h = scene();
    h.event(ShellEvent::WindowState(WindowState {
        caption: CaptionStyle::Drawn,
        maximized: false,
        theme: Theme::Dark,
    }));
    check_golden(&mut h, "composite-dark");
}

#[test]
fn damage_limited_composite_equals_the_full_one() {
    let mut h = scene();
    let full = h.frame();
    let mut part = resincore_gfx::Canvas::new(W, H).expect("canvas");
    part.fill(resincore_gfx::Rgba::rgb(0x12, 0x34, 0x56));
    let b = h.browser().content_rect();
    // Page area in two pieces that split tiles, then the chrome.
    let browser = h.browser_mut();
    browser.composite(&mut part, PxRect::new(0, b.y, 333, b.height));
    browser.composite(&mut part, PxRect::new(333, b.y, W, b.height));
    browser.composite(&mut part, PxRect::new(0, 0, W, b.y as u32));
    assert!(part.pixels == full.pixels, "pieces differ from the whole");
}

/// Rows of column `x` in `c` that are exactly `color` (`0xAARRGGBB`).
fn rows_of(c: &resincore_gfx::Canvas, x: u32, color: u32) -> Vec<u32> {
    (0..c.height)
        .filter(|&y| c.pixels[(y * c.width + x) as usize] == color)
        .collect()
}

/// A fixed header is drawn once, at the top of the viewport, in whichever tile holds that
/// row, before and after the page scrolls (tiles are 256 rows; the viewport spans several).
#[test]
fn fixed_box_is_drawn_once_across_tiles() {
    let net = FakeNet::new();
    net.add_html(
        "https://fixed.test/",
        "<body style='margin:0;background:#ffffff'>\
         <div style='position:fixed;top:0;left:0;right:0;height:40px;background:#ff0000'></div>\
         <div style='height:3000px'></div>",
    );
    let mut h = BrowserHarness::new(Size::new(W, 900), Box::new(net));
    h.command(Command::Navigate("fixed.test".into()));
    h.key(NamedKey::Escape, Modifiers::default().0);
    let red = 0xFFFF_0000;
    let before = rows_of(&h.frame(), W / 2, red);
    assert_eq!(before.len(), 40, "one 40 px header: {before:?}");
    h.wheel((W / 2) as i32, 600, 700);
    h.tick(500);
    let after = rows_of(&h.frame(), W / 2, red);
    assert_eq!(after, before, "the header stays at the top after scrolling");
}
