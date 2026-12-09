//! CSS 2.1 Appendix E paint order, scroll containers, fixed and sticky boxes and images in the
//! display list builder (phase-3 design §6, WP-L1).

use resincore_paint::fixture::{
    FixtureFragment, FixtureKind, FixtureStyles, FixtureText, FixtureTree,
};
use resincore_paint::{
    BoxStyle, FontId, FragmentSource, FragmentView, ImageKeys, Item, LayerView, NO_FRAGMENT,
    PaintLimits, PaintParams, PaintView, Point, Rect, Rgba, StickyView, build_display_list_params,
};

/// A fixture tree with paint facts per fragment.
struct Painted {
    tree: FixtureTree,
    paint: Vec<PaintView>,
}

impl FragmentSource for Painted {
    fn root(&self) -> u32 {
        self.tree.root()
    }
    fn len(&self) -> usize {
        self.tree.len()
    }
    fn fragment(&self, index: u32) -> Option<FragmentView<'_>> {
        let mut v = self.tree.fragment(index)?;
        v.paint = self.paint.get(index as usize).copied().unwrap_or_default();
        Some(v)
    }
}

struct Keys(Vec<(u32, u32)>);

impl ImageKeys for Keys {
    fn image_key(&self, fragment: u32) -> Option<u32> {
        self.0.iter().find(|(f, _)| *f == fragment).map(|(_, k)| *k)
    }
}

/// Style `i` paints background `rgb(i, 0, 0)`.
fn styles(n: u8) -> FixtureStyles {
    let mut s = FixtureStyles::default();
    for i in 0..n {
        s.add(BoxStyle {
            background: Rgba::rgb(i, 0, 0),
            visible: true,
            ..BoxStyle::default()
        });
    }
    s
}

fn boxed(
    style: u32,
    r: Rect,
    children: std::ops::Range<u32>,
    clip: Option<Rect>,
) -> FixtureFragment {
    FixtureFragment {
        kind: FixtureKind::Box {
            style: resincore_paint::StyleId(style),
            border_box: r,
        },
        children,
        clip,
    }
}

fn text(x: i32, y: i32) -> FixtureFragment {
    let mut t = FixtureText::new(FontId(0), 16.0, Point::new(x, y), Rgba::BLACK);
    t.push(1, 640, (0, 0));
    FixtureFragment {
        kind: FixtureKind::Text(t),
        children: 0..0,
        clip: None,
    }
}

fn pv(layer: LayerView, z: i32, order: u32, context: u32) -> PaintView {
    PaintView {
        layer,
        z,
        order,
        context,
        ..PaintView::default()
    }
}

/// The items as short names: `fill:<red>` for fills, item kind otherwise.
fn names(items: &[Item]) -> Vec<String> {
    items
        .iter()
        .map(|i| match i {
            Item::FillRect { color, .. } => format!("fill:{}", color.r),
            Item::Glyphs { .. } => "text".into(),
            Item::PushStackingContext { opacity } => format!("group:{opacity}"),
            Item::PopStackingContext => "/group".into(),
            Item::PushClip { .. } => "clip".into(),
            Item::PopClip => "/clip".into(),
            Item::PushScroll { .. } => "scroll".into(),
            Item::PopScroll => "/scroll".into(),
            Item::Image { image, .. } => format!("image:{image}"),
            other => format!("{other:?}"),
        })
        .collect()
}

fn build(t: &Painted, keys: &Keys, params: PaintParams) -> resincore_paint::DisplayList {
    let s = styles(20);
    let list = build_display_list_params(t, &s, keys, &params, &PaintLimits::default());
    assert_eq!(list.validate(), Ok(()));
    list
}

#[test]
fn appendix_e_order() {
    let r = Rect::from_px(0, 0, 10, 10);
    let tree = FixtureTree {
        fragments: vec![
            boxed(10, r, 1..7, None), // 0 root
            boxed(1, r, 7..8, None),  // 1 block A, holds text
            boxed(2, r, 0..0, None),  // 2 float F
            boxed(3, r, 8..9, None),  // 3 positioned z-auto P
            boxed(4, r, 0..0, None),  // 4 context z -1
            boxed(5, r, 0..0, None),  // 5 context z 2
            boxed(6, r, 9..10, None), // 6 context z 0, opacity
            text(0, 640),             // 7 text in A
            boxed(7, r, 0..0, None),  // 8 block in P
            boxed(8, r, 0..0, None),  // 9 positioned in context 6
        ],
        root: 0,
    };
    let mut paint = vec![PaintView::default(); 10];
    paint[0] = pv(LayerView::Context, 0, 0, NO_FRAGMENT);
    paint[2] = pv(LayerView::Float, 0, 2, NO_FRAGMENT);
    paint[3] = pv(LayerView::Positioned, 0, 3, NO_FRAGMENT);
    paint[4] = pv(LayerView::Context, -1, 4, 0);
    paint[5] = pv(LayerView::Context, 2, 5, 0);
    paint[6] = PaintView {
        opacity: 128,
        ..pv(LayerView::Context, 0, 6, 0)
    };
    paint[9] = pv(LayerView::Positioned, 0, 9, 6);
    let t = Painted { tree, paint };
    let list = build(&t, &Keys(vec![]), PaintParams::default());
    assert_eq!(
        names(&list.items),
        [
            "fill:10",
            "fill:4",
            "fill:1",
            "fill:2",
            "text",
            "fill:3",
            "fill:7",
            "group:128",
            "fill:6",
            "fill:8",
            "/group",
            "fill:5"
        ]
    );
}

#[test]
fn negative_z_sorts_before_blocks_and_ties_keep_tree_order() {
    let r = Rect::from_px(0, 0, 10, 10);
    let tree = FixtureTree {
        fragments: vec![
            boxed(10, r, 1..5, None),
            boxed(1, r, 0..0, None),
            boxed(2, r, 0..0, None),
            boxed(3, r, 0..0, None),
            boxed(4, r, 0..0, None),
        ],
        root: 0,
    };
    let mut paint = vec![PaintView::default(); 5];
    paint[1] = pv(LayerView::Context, -1, 1, NO_FRAGMENT);
    paint[2] = pv(LayerView::Context, -5, 2, NO_FRAGMENT);
    paint[3] = pv(LayerView::Context, 3, 3, NO_FRAGMENT);
    paint[4] = pv(LayerView::Context, 3, 4, NO_FRAGMENT);
    let t = Painted { tree, paint };
    let list = build(&t, &Keys(vec![]), PaintParams::default());
    assert_eq!(
        names(&list.items),
        ["fill:10", "fill:2", "fill:1", "fill:3", "fill:4"]
    );
}

#[test]
fn clips_follow_the_fragment_tree_not_the_paint_order() {
    // A clipping block holds a positioned child: painted later, it gets its clip back.
    let tree = FixtureTree {
        fragments: vec![
            boxed(10, Rect::from_px(0, 0, 100, 100), 1..2, None),
            boxed(
                1,
                Rect::from_px(0, 0, 50, 50),
                2..4,
                Some(Rect::from_px(0, 0, 50, 50)),
            ),
            boxed(2, Rect::from_px(0, 0, 80, 80), 0..0, None),
            boxed(3, Rect::from_px(0, 0, 80, 80), 0..0, None),
        ],
        root: 0,
    };
    let mut paint = vec![PaintView::default(); 4];
    paint[2] = pv(LayerView::Positioned, 0, 2, NO_FRAGMENT);
    let t = Painted { tree, paint };
    let list = build(&t, &Keys(vec![]), PaintParams::default());
    assert_eq!(
        names(&list.items),
        ["fill:10", "fill:1", "clip", "fill:3", "fill:2", "/clip"]
    );
}

#[test]
fn scroll_containers_fixed_sticky_and_images() {
    let px = |v: i32| v * 64;
    let tree = FixtureTree {
        fragments: vec![
            boxed(10, Rect::from_px(0, 0, 100, 2000), 1..4, None),
            // 1 scroll container, clip = padding box, scrolled 20 px down.
            boxed(
                1,
                Rect::from_px(0, 100, 50, 50),
                4..6,
                Some(Rect::from_px(0, 100, 50, 50)),
            ),
            // 2 fixed box at the top of the viewport.
            boxed(2, Rect::from_px(0, 0, 10, 10), 0..0, None),
            // 3 sticky box, top: 0, in the viewport.
            boxed(3, Rect::from_px(0, 300, 10, 10), 0..0, None),
            // 4 content of the scroll container.
            boxed(4, Rect::from_px(0, 100, 50, 200), 0..0, None),
            // 5 a replaced box with an image.
            boxed(5, Rect::from_px(0, 120, 20, 20), 0..0, None),
        ],
        root: 0,
    };
    let mut paint = vec![PaintView::default(); 6];
    paint[1].scroll = Some([0, px(20)]);
    paint[2] = PaintView {
        fixed: true,
        ..pv(LayerView::Context, 0, 2, NO_FRAGMENT)
    };
    paint[3] = PaintView {
        sticky: Some(StickyView {
            insets: [Some(0), None, None, None],
            limit: Rect::from_px(0, 0, 100, 1000),
            scroller: NO_FRAGMENT,
        }),
        ..pv(LayerView::Context, 0, 3, NO_FRAGMENT)
    };
    paint[5].image = Some(Rect::from_px(2, 122, 16, 16));
    let t = Painted { tree, paint };
    let keys = Keys(vec![(5, 7)]);
    let at = |scroll: i32| {
        build(
            &t,
            &keys,
            PaintParams {
                shift: px(scroll),
                scroll_y: px(scroll),
                viewport: Some((px(100), px(100))),
                canvas: None,
            },
        )
    };
    let fill_y = |l: &resincore_paint::DisplayList, red: u8| {
        l.items.iter().find_map(|i| match i {
            Item::FillRect { rect, color } if color.r == red => Some(rect.y),
            _ => None,
        })
    };

    let l = at(0);
    assert_eq!(
        names(&l.items),
        [
            "fill:10", "fill:1", "scroll", "fill:4", "fill:5", "image:7", "/scroll", "fill:2",
            "fill:3"
        ]
    );
    assert!(l.items.contains(&Item::PushScroll {
        clip: Rect::from_px(0, 100, 50, 50),
        offset: [0, px(20)],
    }));
    assert!(l.items.contains(&Item::Image {
        image: 7,
        dest: Rect::from_px(2, 122, 16, 16),
    }));
    // The fixed box stays at the top; the sticky box scrolls until it reaches the top.
    for scroll in [0, 150, 250] {
        let l = at(scroll);
        assert_eq!(fill_y(&l, 2), Some(0), "fixed at {scroll}");
        assert_eq!(fill_y(&l, 3), Some(px(300 - scroll)), "sticky at {scroll}");
        assert_eq!(fill_y(&l, 1), Some(px(100 - scroll)));
    }
    for scroll in [300, 600, 990] {
        let l = at(scroll);
        assert_eq!(fill_y(&l, 3), Some(0), "sticky at {scroll}");
    }
    // Past its limit (1000 px) the sticky box leaves with it.
    let l = at(1200);
    assert_eq!(fill_y(&l, 3), Some(px(990 - 1200)));
    // Fixed boxes ignore where the viewport lands on the canvas only through `shift`.
    let l = build(
        &t,
        &keys,
        PaintParams {
            shift: px(500 - 40),
            scroll_y: px(500),
            viewport: Some((px(100), px(100))),
            canvas: None,
        },
    );
    assert_eq!(fill_y(&l, 2), Some(px(40)));
}

#[test]
fn sticky_in_a_scroll_container_and_bottom_insets() {
    let px = |v: i32| v * 64;
    let tree = FixtureTree {
        fragments: vec![
            boxed(10, Rect::from_px(0, 0, 100, 2000), 1..2, None),
            boxed(
                1,
                Rect::from_px(0, 100, 50, 100),
                2..4,
                Some(Rect::from_px(0, 100, 50, 100)),
            ),
            // Sticks to the container's top.
            boxed(2, Rect::from_px(0, 150, 10, 10), 0..0, None),
            // Sticks to the container's bottom (bottom: 5 px).
            boxed(3, Rect::from_px(0, 400, 10, 10), 0..0, None),
        ],
        root: 0,
    };
    let mut paint = vec![PaintView::default(); 4];
    paint[1].scroll = Some([0, px(80)]);
    paint[2] = PaintView {
        sticky: Some(StickyView {
            insets: [Some(0), None, None, None],
            limit: Rect::from_px(0, 100, 50, 500),
            scroller: 1,
        }),
        ..pv(LayerView::Context, 0, 2, NO_FRAGMENT)
    };
    paint[3] = PaintView {
        sticky: Some(StickyView {
            insets: [None, None, Some(px(5)), None],
            limit: Rect::from_px(0, 100, 50, 500),
            scroller: 1,
        }),
        ..pv(LayerView::Context, 0, 3, NO_FRAGMENT)
    };
    let t = Painted { tree, paint };
    let l = build(&t, &Keys(vec![]), PaintParams::default());
    let fill_y = |red: u8| {
        l.items.iter().find_map(|i| match i {
            Item::FillRect { rect, color } if color.r == red => Some(rect.y),
            _ => None,
        })
    };
    // Scrolled 80 px: the scrollport shows content 180..280. Item coordinates are in content
    // space (the rasterizer subtracts the offset), so "at the top" is y = 180.
    assert_eq!(fill_y(2), Some(px(180)));
    // Bottom sticky: its bottom edge at 280 - 5.
    assert_eq!(fill_y(3), Some(px(265)));
    // Both are inside the scroll container's group.
    assert_eq!(
        names(&l.items),
        ["fill:10", "fill:1", "scroll", "fill:2", "fill:3", "/scroll"]
    );
}

#[test]
fn hostile_paint_facts_stay_valid() {
    let r = Rect::from_px(0, 0, 10, 10);
    let n = 300u32;
    let fragments: Vec<_> = (0..n)
        .map(|i| {
            boxed(
                i % 20,
                r,
                if i + 1 < n { i + 1..i + 2 } else { 0..0 },
                Some(r),
            )
        })
        .collect();
    let paint: Vec<_> = (0..n)
        .map(|i| PaintView {
            layer: [
                LayerView::Context,
                LayerView::Positioned,
                LayerView::Float,
                LayerView::Atomic,
                LayerView::Inline,
            ][(i % 5) as usize],
            z: (i as i32 % 7) - 3,
            opacity: (i * 37 % 256) as u8,
            order: n - i,
            // Contexts pointing at descendants, themselves and nothing.
            context: [NO_FRAGMENT, i, (i + 3) % n, 12345][(i % 4) as usize],
            fixed: i % 11 == 0,
            scroll: (i % 3 == 0).then_some([i32::MAX, -5]),
            sticky: (i % 13 == 0).then_some(StickyView {
                insets: [Some(i32::MIN), Some(i32::MAX), Some(-1), None],
                limit: Rect::new(i32::MIN, i32::MIN, i32::MAX, -1),
                scroller: i * 7 % (n + 5),
            }),
            image: (i % 2 == 0).then_some(Rect::new(i32::MAX, 0, i32::MAX, 5)),
        })
        .collect();
    let t = Painted {
        tree: FixtureTree { fragments, root: 0 },
        paint,
    };
    let keys = Keys((0..n).map(|i| (i, i)).collect());
    for params in [
        PaintParams::default(),
        PaintParams {
            shift: i32::MIN,
            scroll_y: i32::MAX,
            viewport: Some((i32::MAX, -7)),
            canvas: None,
        },
    ] {
        for max_items in [0, 3, 17, 100_000] {
            let limits = PaintLimits {
                max_items,
                max_glyphs: 10,
                max_clip_depth: 4,
            };
            let s = styles(20);
            let l = build_display_list_params(&t, &s, &keys, &params, &limits);
            assert_eq!(l.validate_with(&limits), Ok(()));
        }
    }
}
