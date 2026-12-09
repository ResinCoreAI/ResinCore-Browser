//! Background layers through the whole pipeline, checked pixel by pixel: several gradient
//! layers with their own size, position, repeat, origin and clip (CSS Backgrounds 3 §3), the
//! first layer on top, and a `<body>` background that covers the canvas (§2.11.2).

use resincore_gfx::{Canvas, unpack};
use resincore_render::{Page, PxRect, Viewport};

/// The page drawn into a `w` x `h` canvas (straight RGB per pixel).
fn draw(html: &str, w: u32, h: u32) -> impl Fn(u32, u32) -> (u32, u32, u32) {
    let mut page = Page::load(html, Viewport::new(w, h));
    let mut canvas = Canvas::new(w, h).expect("canvas");
    page.paint(0, PxRect::new(0, 0, w, h), &mut canvas);
    move |x, y| {
        let (_, r, g, b) = unpack(canvas.pixel(x, y).expect("in the canvas"));
        (r, g, b)
    }
}

/// The graph-paper grid of rscraft.resincore.tech: a 24px minor grid and a 96px major one,
/// colors from custom properties, on `<body>` (so on the whole canvas).
const GRID: &str = "<style>
    :root { --grid-major: rgba(11,103,160,.1); --grid-minor: rgba(11,103,160,.05) }
    body {
        margin: 8px; height: 100px;
        background-color: rgb(238,242,242);
        background-image:
            linear-gradient(var(--grid-major) 1px, transparent 1px),
            linear-gradient(90deg, var(--grid-major) 1px, transparent 1px),
            linear-gradient(var(--grid-minor) 1px, transparent 1px),
            linear-gradient(90deg, var(--grid-minor) 1px, transparent 1px);
        background-size: 96px 96px, 96px 96px, 24px 24px, 24px 24px;
    }
    </style><body>";

#[test]
fn grid_lines_every_24px_and_darker_every_96px() {
    let px = draw(GRID, 300, 400);
    let bg = (238, 242, 242);
    // Off every line.
    for (x, y) in [(5, 5), (30, 30), (100, 50), (250, 380)] {
        assert_eq!(px(x, y), bg, "({x}, {y})");
    }
    // Horizontal lines (x = 5 is between vertical ones): one device pixel thick.
    let minor = px(5, 24);
    let major = px(5, 96);
    assert_ne!(minor, bg);
    assert_eq!(px(5, 23), bg);
    assert_eq!(px(5, 25), bg);
    assert_eq!(px(5, 95), bg);
    assert_eq!(px(5, 97), bg);
    // Darker every 96px (both grids draw there), the same color every period.
    assert!(major.0 < minor.0 && minor.0 < bg.0, "{major:?} {minor:?}");
    for y in [48, 72, 120, 144, 168, 216, 240, 264, 312, 336, 360] {
        assert_eq!(px(5, y), minor, "y {y}");
    }
    for y in [0, 192, 288, 384] {
        assert_eq!(px(5, y), major, "y {y}");
    }
    // Vertical lines the same way (y = 5 is between horizontal ones).
    assert_eq!(px(24, 5), minor);
    assert_eq!(px(96, 5), major);
    assert_eq!(px(192, 5), major);
    assert_eq!(px(95, 5), bg);
    assert_eq!(px(97, 5), bg);
    assert_eq!(px(264, 5), minor);
    // Crossings are darker still.
    assert!(px(96, 96).0 < major.0);
    // The grid starts at the canvas origin and covers it beyond the body's box (y 8..108).
    assert_eq!(px(5, 0), major);
    assert_eq!(px(0, 5), major);
    assert_eq!(px(5, 384), major);
    assert_eq!(px(299, 336), minor);
}

#[test]
fn the_first_layer_is_on_top() {
    let px = draw(
        "<body style='margin:0'><div style='width:40px;height:40px;\
         background-image:linear-gradient(red,red),linear-gradient(lime,lime),linear-gradient(blue,blue);\
         background-size:10px 10px,20px 20px,auto;background-repeat:no-repeat'></div>",
        40,
        40,
    );
    assert_eq!(px(5, 5), (255, 0, 0));
    assert_eq!(px(15, 15), (0, 255, 0));
    assert_eq!(px(5, 15), (0, 255, 0));
    assert_eq!(px(25, 25), (0, 0, 255));
    assert_eq!(px(39, 0), (0, 0, 255));
}

#[test]
fn gradients_tile_by_background_size_and_position() {
    let px = draw(
        "<body style='margin:0'>\
         <div style='width:40px;height:8px;background:white linear-gradient(90deg,lime 50%,transparent 50%) 0 0/8px 8px'></div>\
         <div style='width:40px;height:8px;background:white linear-gradient(90deg,lime 2px,transparent 2px) 3px 0/8px'></div>\
         <div style='width:40px;height:10px;background:white radial-gradient(circle closest-side,red 90%,transparent 100%) 0 0/10px 10px'></div>\
         <div style='width:40px;height:8px;background:white linear-gradient(lime 1px,transparent 1px) repeat-x 0 2px/8px 4px'></div>",
        40,
        40,
    );
    let (lime, white, red) = ((0, 255, 0), (255, 255, 255), (255, 0, 0));
    // 8px tiles, the left half lime.
    for x in [0, 3, 8, 11, 32, 35] {
        assert_eq!(px(x, 4), lime, "x {x}");
    }
    for x in [4, 7, 12, 15, 36, 39] {
        assert_eq!(px(x, 4), white, "x {x}");
    }
    // Moved 3px right: 2px lines at 3, 11, 19, ... (and -5).
    for x in [3, 4, 11, 12, 35, 36] {
        assert_eq!(px(x, 12), lime, "x {x}");
    }
    for x in [0, 1, 2, 5, 10, 13] {
        assert_eq!(px(x, 12), white, "x {x}");
    }
    // A tiled radial gradient: a dot in the middle of every 10px tile.
    for x in [5, 15, 25, 35] {
        assert_eq!(px(x, 21), red, "x {x}");
    }
    assert_eq!(px(0, 16), white);
    assert_eq!(px(10, 16), white);
    // `repeat-x`: one 4px-high row of tiles 2px down the box (y 28..32), its 1px line at
    // row 28 only.
    assert_eq!(px(1, 28), lime);
    assert_eq!(px(39, 28), lime);
    for y in [26, 27, 29, 31, 32, 33] {
        assert_eq!(px(1, y), white, "y {y}");
    }
}

#[test]
fn origin_and_clip_boxes() {
    let px = draw(
        "<body style='margin:0'>\
         <div style='width:20px;height:20px;padding:5px;border:5px solid rgba(0,0,0,0);\
         background:lime content-box'></div>\
         <div style='width:20px;height:20px;padding:5px;border:5px solid rgba(0,0,0,0);\
         background:linear-gradient(red 2px,transparent 2px) no-repeat border-box padding-box'></div>",
        40,
        80,
    );
    let (lime, white, red) = ((0, 255, 0), (255, 255, 255), (255, 0, 0));
    // Color clipped to the content box (x, y 10..30).
    assert_eq!(px(10, 10), lime);
    assert_eq!(px(29, 29), lime);
    assert_eq!(px(9, 15), white);
    assert_eq!(px(30, 15), white);
    // Placed in the border box (its 2px line at y 40..42), clipped to the padding box
    // (x, y 5..35 of the second box, y 45..75).
    assert_eq!(px(15, 41), white);
    assert_eq!(px(15, 45), white);
    assert_eq!(px(2, 41), white);
    let px2 = draw(
        "<body style='margin:0'><div style='width:20px;height:20px;padding:5px;\
         border:5px solid rgba(0,0,0,0);background:linear-gradient(red 2px,transparent 2px) \
         no-repeat padding-box border-box'></div>",
        40,
        40,
    );
    // Placed in the padding box (line at y 5..7), clipped to the border box.
    assert_eq!(px2(15, 5), red);
    assert_eq!(px2(15, 6), red);
    assert_eq!(px2(15, 7), white);
    assert_eq!(px2(15, 4), white);
}
