//! Display list building, validation and the byte format.

use resincore_paint::fixture::{
    FixtureBuilder, FixtureFragment, FixtureKind, FixtureStyles, FixtureText, FixtureTree,
};
use resincore_paint::{
    BoxStyle, DecodeError, Decoration, DecorationMetrics, DisplayList, FontId, GlyphInstance, Item,
    PaintLimits, Point, Rect, Rgba, StyleId, ValidateError, build_display_list,
    build_display_list_with,
};

const RED: Rgba = Rgba::rgb(255, 0, 0);
const BLUE: Rgba = Rgba::rgb(0, 0, 255);

fn bg(color: Rgba) -> BoxStyle {
    BoxStyle {
        background: color,
        visible: true,
        ..BoxStyle::default()
    }
}

fn run(x: i32, y: i32, n: usize) -> FixtureText {
    let mut t = FixtureText::new(FontId(3), 16.0, Point::new(x, y), Rgba::BLACK);
    for i in 0..n {
        t.push(i as u16 + 1, 10 * 64, (0, 0));
    }
    t
}

#[test]
fn boxes_text_borders_and_clips() {
    let mut styles = FixtureStyles::default();
    let page = styles.add(bg(Rgba::WHITE));
    let bordered = styles.add(BoxStyle {
        background: Rgba::TRANSPARENT,
        border_widths: [64, 128, 0, 64],
        border_colors: [RED, BLUE, RED, Rgba::TRANSPARENT],
        border_solid: [true, true, true, false],
        padding: [0; 4],
        visible: true,
        decor: None,
    });
    let mut b = FixtureBuilder::new();
    let root = b.add_box(None, page, Rect::from_px(0, 0, 800, 600), None);
    let clipper = b.add_box(
        Some(root),
        bordered,
        Rect::from_px(10, 10, 100, 50),
        Some(Rect::from_px(11, 11, 97, 49)),
    );
    let mut t = run(64 * 12, 64 * 30, 3);
    t.offsets[1] = (64, 128); // mark offset: right 1 px, up 2 px
    t.decoration = Decoration {
        underline: true,
        line_through: true,
        color: None,
        metrics: None,
    };
    b.add_text(Some(clipper), t);
    b.add_marker(Some(root), run(0, 64 * 100, 1));
    let tree = b.build(root);

    let list = build_display_list(&tree, &styles, 64 * 5);
    assert_eq!(list.validate(), Ok(()));
    // Root background, clipper border (left side dropped: not solid and transparent), clip,
    // text, underline, line-through, pop, marker. Breadth-first layout puts the marker before
    // the text in the fragment vector, but paint order follows the tree.
    let kinds: Vec<&str> = list
        .items
        .iter()
        .map(|i| match i {
            Item::FillRect { .. } => "fill",
            Item::Border { .. } => "border",
            Item::Glyphs { .. } => "glyphs",
            Item::PushClip { .. } => "push",
            Item::PopClip => "pop",
            other => panic!("unexpected item {other:?}"),
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "fill", "border", "push", "glyphs", "fill", "fill", "pop", "glyphs"
        ]
    );
    // Scroll shifts y by 5 px.
    assert_eq!(
        list.items[0],
        Item::FillRect {
            rect: Rect::new(0, -64 * 5, 64 * 800, 64 * 600),
            color: Rgba::WHITE
        }
    );
    match &list.items[1] {
        Item::Border { widths, colors, .. } => {
            assert_eq!(*widths, [64, 128, 0, 0]);
            assert_eq!(colors[3], Rgba::TRANSPARENT);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        list.items[2],
        Item::PushClip {
            rect: Rect::from_px(11, 6, 97, 49)
        }
    );
    // Glyph positions: pen advances, offsets are y up.
    assert_eq!(
        &list.glyphs[..3],
        &[
            GlyphInstance {
                glyph: 1,
                x: 64 * 12,
                y: 64 * 25
            },
            GlyphInstance {
                glyph: 2,
                x: 64 * 23,
                y: 64 * 23
            },
            GlyphInstance {
                glyph: 3,
                x: 64 * 32,
                y: 64 * 25
            },
        ]
    );
    // Underline below the baseline, spanning the run's advance.
    let m = DecorationMetrics::from_size(16 * 64);
    assert_eq!(
        list.items[4],
        Item::FillRect {
            rect: Rect::new(
                64 * 12,
                64 * 25 + m.underline_offset,
                64 * 30,
                m.underline_thickness
            ),
            color: Rgba::BLACK
        }
    );
    assert!(list.bounds.width > 0 && list.bounds.height > 0);
}

#[test]
fn hidden_boxes_and_transparent_text_paint_nothing() {
    let mut styles = FixtureStyles::default();
    let hidden = styles.add(BoxStyle {
        visible: false,
        ..bg(RED)
    });
    let shown = styles.add(bg(BLUE));
    let mut b = FixtureBuilder::new();
    let root = b.add_box(None, hidden, Rect::from_px(0, 0, 10, 10), None);
    b.add_box(Some(root), shown, Rect::from_px(1, 1, 2, 2), None);
    let mut t = run(0, 0, 2);
    t.color = Rgba::TRANSPARENT;
    b.add_text(Some(root), t);
    let mut t = run(0, 0, 2);
    t.size_px = f32::NAN;
    b.add_text(Some(root), t);
    // Unknown style id paints nothing.
    b.add_box(Some(root), StyleId(99), Rect::from_px(0, 0, 5, 5), None);
    let list = build_display_list(&b.build(root), &styles, 0);
    assert_eq!(list.items.len(), 1);
    assert!(matches!(list.items[0], Item::FillRect { color: BLUE, .. }));
}

#[test]
fn malformed_trees_terminate_and_stay_valid() {
    let mut styles = FixtureStyles::default();
    let s = styles.add(bg(RED));
    let frag = |children: std::ops::Range<u32>, clip: bool| FixtureFragment {
        kind: FixtureKind::Box {
            style: s,
            border_box: Rect::from_px(0, 0, 4, 4),
        },
        children,
        clip: clip.then(|| Rect::from_px(0, 0, 2, 2)),
    };
    let trees = [
        // Self-reference and a cycle.
        FixtureTree {
            fragments: vec![frag(0..2, true), frag(0..2, true)],
            root: 0,
        },
        // Out-of-range and reversed ranges, out-of-range root.
        FixtureTree {
            fragments: vec![
                frag(core::ops::Range { start: 5, end: 1 }, true),
                frag(1..u32::MAX, true),
            ],
            root: 1,
        },
        FixtureTree {
            fragments: vec![frag(0..1, false)],
            root: 7,
        },
        FixtureTree::default(),
    ];
    for t in &trees {
        let list = build_display_list(t, &styles, i32::MIN);
        assert_eq!(list.validate(), Ok(()));
    }
    // Every fragment lists every fragment: each painted once, clips balanced.
    let n = 2000u32;
    let t = FixtureTree {
        fragments: (0..n).map(|_| frag(0..n, true)).collect(),
        root: 0,
    };
    let list = build_display_list(&t, &styles, 0);
    assert_eq!(list.validate(), Ok(()));
    let fills = list
        .items
        .iter()
        .filter(|i| matches!(i, Item::FillRect { .. }))
        .count();
    assert_eq!(fills, n as usize);
}

#[test]
fn deep_tree_does_not_recurse() {
    let mut styles = FixtureStyles::default();
    let s = styles.add(bg(RED));
    let n = 200_000u32;
    let fragments = (0..n)
        .map(|i| FixtureFragment {
            kind: FixtureKind::Box {
                style: s,
                border_box: Rect::from_px(0, 0, 1, 1),
            },
            children: if i + 1 < n { i + 1..i + 2 } else { 0..0 },
            clip: (i % 2 == 0).then(|| Rect::from_px(0, 0, 9, 9)),
        })
        .collect();
    let t = FixtureTree { fragments, root: 0 };
    let list = build_display_list(&t, &styles, 0);
    // Clip nesting stops at the 4096 limit: fragment 8192 cannot push its clip, so its
    // children are not painted (clipped content never escapes). The list is still valid.
    assert_eq!(list.validate(), Ok(()));
    assert_eq!(list.items.len(), 8193 + 2 * 4096);

    // Without clips the whole 200,000-deep chain is painted.
    let mut t = t;
    t.fragments.iter_mut().for_each(|f| f.clip = None);
    let list = build_display_list(&t, &styles, 0);
    assert_eq!(list.items.len(), n as usize);
}

#[test]
fn item_limit_cuts_the_list_but_keeps_it_valid() {
    let mut styles = FixtureStyles::default();
    let s = styles.add(bg(RED));
    let mut b = FixtureBuilder::new();
    let root = b.add_box(
        None,
        s,
        Rect::from_px(0, 0, 9, 9),
        Some(Rect::from_px(0, 0, 5, 5)),
    );
    let mut parent = root;
    for _ in 0..50 {
        parent = b.add_box(
            Some(parent),
            s,
            Rect::from_px(0, 0, 9, 9),
            Some(Rect::from_px(0, 0, 5, 5)),
        );
        b.add_text(Some(parent), run(0, 0, 4));
    }
    let tree = b.build(root);
    for max_items in [0, 1, 2, 3, 7, 20, 64] {
        let limits = PaintLimits {
            max_items,
            max_glyphs: 9,
            max_clip_depth: 5,
        };
        let list = build_display_list_with(&tree, &styles, 0, &limits);
        assert!(list.items.len() <= max_items);
        assert!(list.glyphs.len() <= 9);
        assert_eq!(list.validate_with(&limits), Ok(()), "max_items {max_items}");
    }
}

#[test]
fn validate_rejects_bad_lists() {
    let g = |range: std::ops::Range<u32>, size_px: f32| Item::Glyphs {
        font: FontId(0),
        size_px,
        color: Rgba::BLACK,
        range,
    };
    let mut l = DisplayList::new();
    l.glyphs = vec![GlyphInstance::default(); 3];
    let cases: Vec<(Vec<Item>, ValidateError)> = vec![
        (
            vec![Item::PopClip],
            ValidateError::UnbalancedPopClip { item: 0 },
        ),
        (
            vec![
                Item::PushClip {
                    rect: Rect::default(),
                },
                Item::PushClip {
                    rect: Rect::default(),
                },
                Item::PopClip,
            ],
            ValidateError::UnclosedClip { open: 1 },
        ),
        (
            vec![g(0..4, 12.0)],
            ValidateError::GlyphRangeOutOfBounds { item: 0 },
        ),
        (
            vec![
                g(0..3, 12.0),
                g(core::ops::Range { start: 2, end: 1 }, 12.0),
            ],
            ValidateError::GlyphRangeOutOfBounds { item: 1 },
        ),
        (
            vec![g(0..1, f32::NAN)],
            ValidateError::BadGlyphSize { item: 0 },
        ),
        (vec![g(0..1, 0.0)], ValidateError::BadGlyphSize { item: 0 }),
        (vec![g(0..1, 1e9)], ValidateError::BadGlyphSize { item: 0 }),
        (
            vec![Item::FillRect {
                rect: Rect::new(0, 0, -1, 5),
                color: RED,
            }],
            ValidateError::NegativeSize { item: 0 },
        ),
        (
            vec![Item::Border {
                rect: Rect::from_px(0, 0, 5, 5),
                widths: [1, 1, -1, 1],
                colors: [RED; 4],
            }],
            ValidateError::NegativeSize { item: 0 },
        ),
    ];
    for (items, want) in cases {
        l.items = items;
        assert_eq!(l.validate(), Err(want));
    }
    // Depth and count limits.
    l.items = vec![
        Item::PushClip {
            rect: Rect::default()
        };
        3
    ];
    l.items.extend(vec![Item::PopClip; 3]);
    let tight = PaintLimits {
        max_items: 100,
        max_glyphs: 100,
        max_clip_depth: 2,
    };
    assert_eq!(
        l.validate_with(&tight),
        Err(ValidateError::ClipTooDeep { item: 2 })
    );
    assert_eq!(l.validate(), Ok(()));
    let tiny = PaintLimits {
        max_items: 5,
        ..tight
    };
    assert_eq!(l.validate_with(&tiny), Err(ValidateError::TooManyItems));
    let few_glyphs = PaintLimits {
        max_glyphs: 2,
        ..PaintLimits::default()
    };
    assert_eq!(
        l.validate_with(&few_glyphs),
        Err(ValidateError::TooManyGlyphs)
    );
}

#[test]
fn byte_format_round_trips_and_rejects_garbage() {
    let mut l = DisplayList::new();
    l.glyphs = vec![
        GlyphInstance {
            glyph: 7,
            x: -5,
            y: i32::MAX,
        },
        GlyphInstance {
            glyph: 65535,
            x: 1,
            y: 2,
        },
    ];
    l.items = vec![
        Item::PushClip {
            rect: Rect::new(1, 2, 3, 4),
        },
        Item::FillRect {
            rect: Rect::new(-1, -2, 30, 40),
            color: Rgba::new(1, 2, 3, 4),
        },
        Item::Border {
            rect: Rect::from_px(0, 0, 9, 9),
            widths: [1, 2, 3, 4],
            colors: [RED, BLUE, Rgba::BLACK, Rgba::WHITE],
        },
        Item::Glyphs {
            font: FontId(9),
            size_px: 13.5,
            color: BLUE,
            range: 0..2,
        },
        Item::PopClip,
    ];
    l.bounds = Rect::new(5, 6, 7, 8);
    let mut bytes = Vec::new();
    l.encode(&mut bytes);
    let back = DisplayList::decode(&bytes, &PaintLimits::default()).unwrap();
    assert_eq!(back, l);

    let limits = PaintLimits::default();
    assert_eq!(
        DisplayList::decode(b"nope", &limits),
        Err(DecodeError::BadMagic)
    );
    for cut in 0..bytes.len() {
        assert!(DisplayList::decode(&bytes[..cut], &limits).is_err());
    }
    let mut extra = bytes.clone();
    extra.push(0);
    assert_eq!(
        DisplayList::decode(&extra, &limits),
        Err(DecodeError::TrailingBytes)
    );
    // A huge item count must not allocate or loop on its own.
    let mut huge = b"PDL1".to_vec();
    huge.extend_from_slice(&[0; 16]);
    huge.extend_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(
        DisplayList::decode(&huge, &limits),
        Err(DecodeError::TooLarge)
    );
    huge.truncate(20);
    huge.extend_from_slice(&5_000_000u32.to_le_bytes());
    assert_eq!(
        DisplayList::decode(&huge, &limits),
        Err(DecodeError::Truncated)
    );
    let mut bad_tag = b"PDL1".to_vec();
    bad_tag.extend_from_slice(&[0; 16]);
    bad_tag.extend_from_slice(&1u32.to_le_bytes());
    bad_tag.push(42);
    assert_eq!(
        DisplayList::decode(&bad_tag, &limits),
        Err(DecodeError::BadTag(42))
    );
}

#[test]
fn phase3_items_round_trip_and_validate_groups() {
    let r = |x: i32| Rect {
        x,
        y: 0,
        width: 64,
        height: 64,
    };
    let list = DisplayList {
        items: vec![
            Item::PushStackingContext { opacity: 128 },
            Item::PushScroll {
                clip: r(0),
                offset: [0, 640],
            },
            Item::SelectionHighlight {
                rect: r(1),
                color: Rgba::BLACK,
            },
            Item::Caret {
                rect: r(2),
                color: Rgba::BLACK,
            },
            Item::Image {
                image: 7,
                dest: r(3),
            },
            Item::PopScroll,
            Item::PopStackingContext,
        ],
        glyphs: vec![],
        bounds: r(0),
    };
    assert_eq!(list.validate(), Ok(()));
    let mut bytes = Vec::new();
    list.encode(&mut bytes);
    assert_eq!(
        DisplayList::decode(&bytes, &PaintLimits::default()),
        Ok(list.clone())
    );

    // A scroll container closed by the wrong pop.
    let mut bad = list.clone();
    bad.items.swap(5, 6);
    assert!(matches!(
        bad.validate(),
        Err(ValidateError::UnbalancedGroup { .. })
    ));
    // A clip pop cannot close a scroll container.
    let mut bad = list.clone();
    bad.items[5] = Item::PopClip;
    assert!(matches!(
        bad.validate(),
        Err(ValidateError::UnbalancedPopClip { .. })
    ));
    // Negative scroll offsets are rejected.
    let mut bad = list;
    bad.items[1] = Item::PushScroll {
        clip: r(0),
        offset: [-1, 0],
    };
    assert!(matches!(
        bad.validate(),
        Err(ValidateError::NegativeScroll { .. })
    ));
}
