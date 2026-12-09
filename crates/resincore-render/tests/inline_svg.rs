//! Inline `<svg>` in HTML: drawn by `resincore_svg` into its CSS box, with `<use>` of a
//! `<symbol>` sprite elsewhere in the page, CSS paint properties and `currentColor` from the
//! HTML `color`.

use resincore_render::{Page, Viewport};

const W: u32 = 200;
const H: u32 = 120;

const WHITE: u32 = 0xFFFF_FFFF;

fn render(html: &str) -> Vec<u32> {
    let mut page = Page::load_bytes(html.as_bytes(), Some("utf-8"), Viewport::new(W, H));
    page.render_viewport(0, W, H).pixels
}

fn px(pixels: &[u32], x: u32, y: u32) -> u32 {
    pixels[(y * W + x) as usize]
}

/// A sprite of `<symbol>`s (hidden 0 × 0 svg) and an icon referring to one of them.
const SPRITE: &str = r##"<svg width="0" height="0" style="position:absolute" aria-hidden="true">
  <symbol id="i-bar" viewBox="0 0 24 24">
    <path d="M2 12H22"/>
    <rect x="2" y="16" width="20" height="6"/>
  </symbol>
</svg>"##;

#[test]
fn use_of_a_sprite_symbol_is_stroked_in_current_color() {
    let html = format!(
        r##"<!doctype html><style>
        body {{ margin: 0; background: #fff }}
        img, svg {{ max-width: 100%; display: block }}
        .i {{ width: 48px; height: 48px; fill: none; stroke: currentColor; stroke-width: 4;
              stroke-linecap: round; stroke-linejoin: round }}
        </style><body>{SPRITE}
        <div style="color: #0000ff; margin: 10px"><svg class="i" aria-hidden="true"><use href="#i-bar"></use></svg></div>
        <div style="color: #ff0000; margin: 0 0 0 100px; position: absolute; top: 10px"><svg class="i"><use xlink:href="#i-bar"/></svg></div>"##
    );
    let p = render(&html);
    // The symbol's 24-unit viewBox fills the 48 px box at (10, 10): the line `M2 12H22` is
    // y = 10 + 24, x = 14..54, 8 px wide.
    assert_eq!(px(&p, 34, 34), 0xFF00_00FF, "stroke of the line");
    assert_eq!(px(&p, 16, 34), 0xFF00_00FF, "stroke near the start");
    assert_eq!(px(&p, 34, 14), WHITE, "above the stroke");
    // The rect (y = 16..22 → 42..54 px) is stroked, not filled (`fill: none` inherited
    // through the `<use>`).
    assert_eq!(px(&p, 34, 42), 0xFF00_00FF, "rect top edge");
    assert_eq!(px(&p, 34, 48), WHITE, "rect inside is not filled");
    assert_eq!(px(&p, 34, 54), 0xFF00_00FF, "rect bottom edge");
    // `xlink:href`, another color.
    assert_eq!(px(&p, 124, 34), 0xFFFF_0000, "xlink:href icon in red");
    assert_eq!(px(&p, 124, 48), WHITE);
    // Nothing outside the boxes.
    assert_eq!(px(&p, 80, 34), WHITE);
    assert_eq!(px(&p, 34, 100), WHITE);
}

#[test]
fn zero_size_sprite_draws_nothing() {
    let html = r##"<!doctype html><style>body { margin: 0; background: #fff }</style><body>
        <svg width="0" height="0"><symbol id="a" viewBox="0 0 1 1"><rect width="1" height="1"/></symbol>
        <rect width="500" height="500" fill="red"/></svg>
        <svg width="0" height="0" style="position:absolute"><rect width="500" height="500" fill="red"/></svg>"##;
    let p = render(html);
    assert!(
        p.iter().all(|&c| c == WHITE),
        "a 0 x 0 svg painted something"
    );
}

#[test]
fn presentation_attributes_and_author_rules_apply() {
    let html = r##"<!doctype html><style>
        body { margin: 0; background: #fff }
        svg.g path.second { stroke: #00ff00 }
        </style><body>
        <svg class="g" width="40" height="40" viewBox="0 0 10 10" fill="none" stroke="red" stroke-width="2">
          <path d="M0 2H10"/><path class="second" d="M0 8H10"/>
        </svg>"##;
    let p = render(html);
    // 4 px per unit: y = 8 and y = 32, 8 px wide strokes.
    assert_eq!(px(&p, 20, 8), 0xFFFF_0000, "attribute stroke inherited");
    assert_eq!(
        px(&p, 20, 32),
        0xFF00_FF00,
        "author rule beats the inherited attribute"
    );
    assert_eq!(px(&p, 20, 20), WHITE, "fill=none");
    assert_eq!(px(&p, 60, 8), WHITE, "outside the 40 px box");
}
