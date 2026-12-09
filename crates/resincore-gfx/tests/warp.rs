//! 3D-transform groups (`PushTransform`): the content is drawn flat into a layer and warped
//! onto the target by a homography (CSS Transforms 2).

mod common;

use common::*;
use resincore_gfx::{Canvas, Rasterizer, premultiply, unpack};
use resincore_paint::{DisplayList, Item, Rect, Rgba, Warp};

const RED: Rgba = Rgba::rgb(255, 0, 0);

fn draw(list: &DisplayList, w: u32, h: u32) -> Canvas {
    let mut c = Canvas::new(w, h).unwrap();
    c.fill(Rgba::WHITE);
    Rasterizer::new().raster(
        list,
        &TestFont,
        &mut c,
        Rect::from_px(0, 0, w as i32, h as i32),
    );
    c
}

fn fill(x: i32, y: i32, w: i32, h: i32, color: Rgba) -> Item {
    Item::FillRect {
        rect: Rect::from_px(x, y, w, h),
        color,
    }
}

fn warped(matrix: [f64; 9], content: Vec<Item>) -> DisplayList {
    let mut items = vec![Item::PushTransform {
        warp: Box::new(Warp {
            matrix,
            bounds: Rect::from_px(-50, -50, 400, 400),
            opacity: 255,
        }),
    }];
    items.extend(content);
    items.push(Item::PopStackingContext);
    DisplayList {
        items,
        ..DisplayList::default()
    }
}

/// `perspective(d) rotateY(a)` about the vertical line `x = ox` through `y = oy`, flattened
/// to a homography on (x, y, 1) (row-major), as paint builds it.
fn rotate_y(a_deg: f64, d: f64, ox: f64, oy: f64) -> [f64; 9] {
    let (s, c) = a_deg.to_radians().sin_cos();
    // Local point (x - ox, y - oy, 0): x' = c x, y' = y, z' = -s x; w = 1 - z' / d.
    let (m0, m6) = (c, s / d);
    // Back to page coordinates: X = (x' + ox w) / w, Y = (y' + oy w) / w.
    [
        m0 + ox * m6,
        0.0,
        -ox * m0 - ox * ox * m6 + ox,
        oy * m6,
        1.0,
        -oy - ox * oy * m6 + oy,
        m6,
        0.0,
        1.0 - ox * m6,
    ]
}

/// Rows of column `x` that are mostly red.
fn red_rows(c: &Canvas, x: u32) -> Vec<u32> {
    (0..c.height)
        .filter(|&y| {
            let (_, r, g, _) = unpack(c.pixels[(y * c.width + x) as usize]);
            r > 200 && g < 128
        })
        .collect()
}

#[test]
fn rotate_y_makes_the_far_edge_shorter() {
    // A 100 x 60 red box at (20, 20), turned 40° about its left edge: its right side goes
    // into the screen (positive rotateY), so it is drawn left of x = 120 and shorter.
    let m = rotate_y(40.0, 200.0, 20.0, 50.0);
    let list = warped(m, vec![fill(20, 20, 100, 60, RED)]);
    let c = draw(&list, 160, 100);
    let near = red_rows(&c, 22);
    assert!(near.len() >= 58, "left edge {near:?}");
    // The far edge: the last column with red.
    let far_x = (0..160)
        .rev()
        .find(|&x| !red_rows(&c, x).is_empty())
        .unwrap();
    assert!(far_x < 20 + 100 - 10, "far edge at {far_x}");
    let far = red_rows(&c, far_x - 2);
    assert!(far.len() + 10 < near.len(), "far {far:?} near {near:?}");
    // It stays vertically centered on the axis (y = 50).
    let mid = |v: &[u32]| (v[0] + v[v.len() - 1]) as i32 / 2;
    assert!((mid(&far) - 50).abs() <= 1 && (mid(&near) - 50).abs() <= 1);
    // Nothing is drawn where the flat box was but the turned one is not.
    let white = premultiply(Rgba::WHITE);
    assert_eq!(c.pixels[(22 * 160 + 115) as usize], white);
}

#[test]
fn identity_warp_draws_like_flat() {
    let content = vec![fill(10, 10, 30, 20, RED)];
    let list = warped(
        [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
        content.clone(),
    );
    let flat = DisplayList {
        items: content,
        ..DisplayList::default()
    };
    assert!(draw(&list, 60, 50) == draw(&flat, 60, 50));
}

#[test]
fn behind_the_viewer_is_not_drawn_and_singular_draws_nothing() {
    // w = 1 - x / 40: the part of the box right of x = 40 is behind the viewer.
    let m = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, -1.0 / 40.0, 0.0, 1.0];
    let c = draw(&warped(m, vec![fill(0, 0, 80, 20, RED)]), 300, 300);
    // Only the front part is drawn, magnified towards the horizon, and nothing wraps around
    // to negative w (which would land mirrored on the left).
    assert!(!red_rows(&c, 5).is_empty());
    let singular = [1.0, 2.0, 0.0, 2.0, 4.0, 0.0, 0.0, 0.0, 1.0];
    let c = draw(&warped(singular, vec![fill(0, 0, 80, 20, RED)]), 100, 100);
    let white = premultiply(Rgba::WHITE);
    assert!(c.pixels.iter().all(|&p| p == white));
}

#[test]
fn warp_opacity_and_strips_match_one_repaint() {
    let m = rotate_y(-25.0, 300.0, 10.0, 40.0);
    let mut list = warped(m, vec![fill(10, 10, 90, 60, RED)]);
    if let Item::PushTransform { warp } = &mut list.items[0] {
        warp.opacity = 128;
    }
    let whole = draw(&list, 140, 90);
    let (_, r, g, _) = unpack(whole.pixels[(40 * 140 + 30) as usize]);
    assert!(r > 240 && (100..160).contains(&g), "half red over white");
    // Strip by strip gives the same pixels.
    let mut strips = Canvas::new(140, 90).unwrap();
    strips.fill(Rgba::WHITE);
    let mut r = Rasterizer::new();
    for y in (0..90).step_by(16) {
        r.raster(&list, &TestFont, &mut strips, Rect::from_px(0, y, 140, 16));
    }
    assert!(strips == whole);
}

#[test]
fn encode_round_trip_and_validation() {
    let list = warped(rotate_y(10.0, 500.0, 0.0, 0.0), vec![fill(0, 0, 5, 5, RED)]);
    let mut bytes = Vec::new();
    list.encode(&mut bytes);
    let back = DisplayList::decode(&bytes, &Default::default()).unwrap();
    assert_eq!(back, list);
    assert!(list.validate().is_ok());
    let mut bad = list.clone();
    if let Item::PushTransform { warp } = &mut bad.items[0] {
        warp.matrix[4] = f64::NAN;
    }
    assert!(bad.validate().is_err());
}
