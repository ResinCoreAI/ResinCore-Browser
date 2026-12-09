#![no_main]
//! Fuzz target `display_list` (phase-2 design §13).
//!
//! Two halves, chosen by byte 0:
//! - even: the rest is the display-list byte format. Invariants: no panic; a list that decodes
//!   re-encodes to exactly the input bytes; `validate` never panics and is deterministic.
//! - odd: the rest describes a (possibly malformed) fragment tree: children ranges, clips,
//!   boxes and text runs taken from the bytes. Invariants: no panic or hang, and the list
//!   `build_display_list_with` returns always passes `validate_with` for the same limits.

use std::sync::Arc;

use libfuzzer_sys::fuzz_target;
use resincore_css as css;
use resincore_css::Length;
use resincore_css::decor::{
    BgBox, BgPlace, BoxDecor, ColorStop, Gradient, LinearDir, RadialSize, Shadow,
};
use resincore_paint::fixture::{FixtureFragment, FixtureKind, FixtureStyles, FixtureText, FixtureTree};
use resincore_paint::{
    BoxStyle, Decoration, DisplayList, FontId, PaintLimits, Point, Rect, Rgba, StyleId,
    build_display_list_with,
};

struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn u8(&mut self) -> u8 {
        match self.0.split_first() {
            Some((b, rest)) => {
                self.0 = rest;
                *b
            }
            None => 0,
        }
    }
    fn i32(&mut self) -> i32 {
        i32::from_le_bytes([self.u8(), self.u8(), self.u8(), self.u8()])
    }
    fn small(&mut self) -> i32 {
        // Mostly page-sized values with occasional extremes.
        match self.u8() % 8 {
            0 => self.i32(),
            _ => i16::from_le_bytes([self.u8(), self.u8()]) as i32 * 16,
        }
    }
    fn rect(&mut self) -> Rect {
        Rect::new(self.small(), self.small(), self.small(), self.small())
    }
    fn rgba(&mut self) -> Rgba {
        Rgba::new(self.u8(), self.u8(), self.u8(), self.u8())
    }
}

/// Box decorations (modern-css design §5) for one style, or none.
fn decor(b: &mut Bytes<'_>) -> Option<Arc<BoxDecor>> {
    if b.u8() % 4 != 0 {
        return None;
    }
    let len = |b: &mut Bytes<'_>| match b.u8() % 3 {
        0 => Length::Px(b.small()),
        1 => Length::Percent(b.small()),
        _ => Length::Calc(b.small(), b.small()),
    };
    let css_rgba = |b: &mut Bytes<'_>| css::Rgba::new(b.u8(), b.u8(), b.u8(), b.u8());
    let mut stops = Vec::new();
    for _ in 0..(b.u8() % 6) {
        let pos = if b.u8() & 1 == 0 { None } else { Some(len(b)) };
        stops.push(ColorStop {
            color: css_rgba(b),
            pos,
        });
    }
    let stops: Arc<[ColorStop]> = Arc::from(stops);
    let bg_box = |b: &mut Bytes<'_>| match b.u8() % 3 {
        0 => BgBox::Border,
        1 => BgBox::Padding,
        _ => BgBox::Content,
    };
    let place = |b: &mut Bytes<'_>| BgPlace {
        origin: bg_box(b),
        clip: bg_box(b),
        ..BgPlace::default()
    };
    let mut images = Vec::new();
    for _ in 0..(b.u8() % 3) {
        let repeating = b.u8() & 1 != 0;
        images.push(match b.u8() % 3 {
            0 => None,
            1 => Some(Gradient::Linear {
                dir: if b.u8() & 1 == 0 {
                    LinearDir::Angle(b.i32())
                } else {
                    LinearDir::Corner {
                        right: b.u8() & 1 != 0,
                        bottom: b.u8() & 1 != 0,
                    }
                },
                stops: stops.clone(),
                repeating,
                place: place(b),
            }),
            _ => Some(Gradient::Radial {
                circle: b.u8() & 1 != 0,
                size: match b.u8() % 5 {
                    0 => RadialSize::ClosestSide,
                    1 => RadialSize::FarthestSide,
                    2 => RadialSize::ClosestCorner,
                    3 => RadialSize::FarthestCorner,
                    _ => RadialSize::Radii(len(b), len(b)),
                },
                at: [len(b), len(b)],
                stops: stops.clone(),
                repeating,
                place: place(b),
            }),
        });
    }
    let mut shadows = Vec::new();
    for _ in 0..(b.u8() % 3) {
        shadows.push(Shadow {
            offset: [b.small(), b.small()],
            blur: b.small(),
            spread: b.small(),
            color: css_rgba(b),
            inset: b.u8() & 1 != 0,
        });
    }
    let radii = [[len(b), len(b)], [len(b), len(b)], [len(b), len(b)], [len(b), len(b)]];
    Some(Arc::new(BoxDecor {
        images: Arc::from(images),
        color_clip: bg_box(b),
        shadows: Arc::from(shadows),
        radii,
        space: None,
    }))
}

fn tree_case(data: &[u8]) {
    let mut b = Bytes(data);
    let limits = PaintLimits {
        max_items: 1 + b.u8() as usize * 4,
        max_glyphs: b.u8() as usize * 8,
        max_clip_depth: b.u8() as usize % 16,
    };
    let mut styles = FixtureStyles::default();
    for _ in 0..(b.u8() % 8) {
        styles.add(BoxStyle {
            background: b.rgba(),
            border_widths: [b.small(), b.small(), b.small(), b.small()],
            border_colors: [b.rgba(), b.rgba(), b.rgba(), b.rgba()],
            border_solid: [b.u8() & 1 != 0, b.u8() & 1 != 0, true, b.u8() & 1 != 0],
            visible: b.u8() & 3 != 0,
            padding: [b.small(), b.small(), b.small(), b.small()],
            decor: decor(&mut b),
        });
    }
    let n = b.u8() as u32 % 64;
    let mut tree = FixtureTree {
        fragments: Vec::new(),
        root: b.u8() as u32 % (n + 2),
    };
    for _ in 0..n {
        let start = b.u8() as u32 % (n + 4);
        let end = b.u8() as u32 % (n + 4);
        let clip = (b.u8() & 1 != 0).then(|| b.rect());
        let kind = match b.u8() % 3 {
            0 => FixtureKind::Box {
                style: StyleId(b.u8() as u32 % 10),
                border_box: b.rect(),
            },
            k => {
                let mut t = FixtureText::new(
                    FontId(b.u8() as u32),
                    f32::from_bits(b.i32() as u32),
                    Point::new(b.small(), b.small()),
                    b.rgba(),
                );
                if b.u8() & 1 != 0 {
                    t.size_px = (b.u8() as f32) / 4.0;
                }
                for _ in 0..(b.u8() % 16) {
                    t.glyphs.push(b.u8() as u16);
                }
                for _ in 0..(b.u8() % 16) {
                    t.advances.push(b.small());
                }
                for _ in 0..(b.u8() % 16) {
                    t.offsets.push((b.small(), b.small()));
                }
                let d = b.u8();
                t.decoration = Decoration {
                    underline: d & 1 != 0,
                    line_through: d & 2 != 0,
                    color: if d & 4 != 0 { Some(b.rgba()) } else { None },
                    metrics: None,
                };
                if k == 1 {
                    FixtureKind::Text(t)
                } else {
                    FixtureKind::Marker(t)
                }
            }
        };
        tree.fragments.push(FixtureFragment {
            kind,
            children: start..end,
            clip,
        });
    }
    let scroll = b.small();
    let list = build_display_list_with(&tree, &styles, scroll, &limits);
    assert_eq!(list.validate_with(&limits), Ok(()));
    assert!(list.items.len() <= limits.max_items);
    assert!(list.glyphs.len() <= limits.max_glyphs);
}

fn bytes_case(data: &[u8]) {
    let limits = PaintLimits {
        max_items: 1 << 16,
        max_glyphs: 1 << 16,
        max_clip_depth: 64,
    };
    if let Ok(list) = DisplayList::decode(data, &limits) {
        let mut again = Vec::new();
        list.encode(&mut again);
        assert_eq!(again, data);
        assert_eq!(list.validate_with(&limits), list.validate_with(&limits));
    }
}

fuzz_target!(|data: &[u8]| {
    match data.split_first() {
        Some((sel, rest)) if sel & 1 == 0 => bytes_case(rest),
        Some((_, rest)) => tree_case(rest),
        None => {}
    }
});
