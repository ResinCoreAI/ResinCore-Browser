//! CSS animations and transitions drawn by the page (css-animations design §6): the same
//! page sampled at two frame times gives different pixels.

use resincore_ipc::{InputEvent, IpcPoint, Modifiers};
use resincore_layout::PX;
use resincore_render::{Page, Viewport};

const SLIDE: &str = r#"<style>
@keyframes slide {
  from { transform: translateX(0); background-color: #ff0000 }
  to { transform: translateX(200px); background-color: #0000ff }
}
body { margin: 0 }
div { width: 50px; height: 50px; animation: slide 1s linear infinite alternate }
</style><div></div>"#;

fn page(html: &str) -> Page {
    Page::load(html, Viewport::new(300, 80))
}

/// Pixel at (x, y) as 0xAARRGGBB.
fn at(page: &mut Page, x: u32, y: u32) -> u32 {
    page.render_viewport(0, 300, 80)
        .pixel(x, y)
        .expect("inside the canvas")
}

fn rgb(p: u32) -> (u32, u32, u32) {
    ((p >> 16) & 0xFF, (p >> 8) & 0xFF, p & 0xFF)
}

#[test]
fn keyframes_move_and_recolour_between_frames() {
    let mut p = page(SLIDE);
    p.set_animations_enabled(true);
    assert!(p.animating(), "a new animation waits for its first frame");
    p.advance_animations(10_000);
    let start = p.render_viewport(0, 300, 80);
    assert_eq!(rgb(start.pixel(25, 25).unwrap_or(0)), (255, 0, 0));
    assert!(p.advance_animations(10_500), "a style changed");
    let mid = p.render_viewport(0, 300, 80);
    assert_ne!(
        start.to_rgba8(),
        mid.to_rgba8(),
        "different pixels half a second later"
    );
    // Half way: 100px along, half red half blue.
    assert_eq!(
        rgb(mid.pixel(25, 25).unwrap_or(0)),
        (255, 255, 255),
        "moved away"
    );
    let (r, g, b) = rgb(mid.pixel(125, 25).unwrap_or(0));
    assert!(
        r.abs_diff(128) <= 2 && g == 0 && b.abs_diff(128) <= 2,
        "{r} {g} {b}"
    );
    // Alternate: back at the start after two seconds.
    p.advance_animations(12_000);
    assert_eq!(rgb(at(&mut p, 25, 25)), (255, 0, 0));
    assert!(p.animating(), "infinite animations keep running");
}

#[test]
fn animations_are_off_until_enabled() {
    let mut p = page(SLIDE);
    assert!(!p.animations_enabled());
    assert!(!p.animating());
    assert!(!p.advance_animations(500));
    // The base style: no background.
    assert_eq!(rgb(at(&mut p, 25, 25)), (255, 255, 255));
}

#[test]
fn finished_animation_stops_asking_for_frames() {
    let html = r#"<style>
    @keyframes fade { from { opacity: 0 } to { opacity: 1 } }
    body { margin: 0 }
    div { width: 50px; height: 50px; background: #000; animation: fade 200ms linear }
    </style><div></div>"#;
    let mut p = page(html);
    p.set_animations_enabled(true);
    p.advance_animations(0);
    assert_eq!(
        rgb(at(&mut p, 25, 25)),
        (255, 255, 255),
        "opacity 0 at the start"
    );
    p.advance_animations(100);
    let (r, ..) = rgb(at(&mut p, 25, 25));
    assert!((100..=155).contains(&r), "half faded: {r}");
    p.advance_animations(250);
    assert_eq!(rgb(at(&mut p, 25, 25)), (0, 0, 0));
    assert!(!p.animating(), "nothing runs: no more frames");
    assert!(!p.advance_animations(400), "and nothing changes");
}

#[test]
fn hover_starts_a_transition() {
    let html = r#"<style>
    body { margin: 0 }
    div { width: 50px; height: 50px; background: #ff0000; transition: background-color 1s linear }
    div:hover { background: #0000ff }
    </style><div></div>"#;
    let mut p = page(html);
    p.set_animations_enabled(true);
    assert!(!p.animating());
    let over = InputEvent::PointerMove {
        pos: IpcPoint {
            x: 10 * PX,
            y: 10 * PX,
        },
        buttons: 0,
        mods: Modifiers(0),
    };
    p.handle_input(&over, 0);
    assert!(p.animating(), "the hover started a transition");
    assert_eq!(
        rgb(at(&mut p, 25, 25)),
        (255, 0, 0),
        "still red before the first frame"
    );
    p.advance_animations(1_000);
    p.advance_animations(1_500);
    let (r, g, b) = rgb(at(&mut p, 25, 25));
    assert!(
        r.abs_diff(128) <= 2 && g == 0 && b.abs_diff(128) <= 2,
        "{r} {g} {b}"
    );
    p.advance_animations(2_100);
    assert_eq!(rgb(at(&mut p, 25, 25)), (0, 0, 255));
    assert!(!p.animating());
}

#[test]
fn reduced_motion_media_query() {
    let html = r#"<style>
    body { margin: 0 }
    div { width: 50px; height: 50px; background: #ff0000 }
    @media (prefers-reduced-motion: reduce) { div { background: #00ff00 } }
    </style><div></div>"#;
    let mut p = page(html);
    assert_eq!(rgb(at(&mut p, 25, 25)), (255, 0, 0));
    p.set_reduced_motion(true);
    assert_eq!(rgb(at(&mut p, 25, 25)), (0, 255, 0));
}
