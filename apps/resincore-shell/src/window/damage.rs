//! Damage: the `Redraw` rectangles the browser asked for since the last frame, turned into
//! the regions that are composited and presented (design §15: present only what changed).

use resincore_browser::{DamageRect, Size};
use resincore_gfx::present::PresentRect;

/// Most rectangles kept; more make the next frame a full one.
pub(crate) const MAX_RECTS: usize = 64;

/// Damage collected between two frames.
#[derive(Debug, Default)]
pub(crate) struct Damage {
    rects: Vec<DamageRect>,
    full: bool,
}

fn area(r: DamageRect) -> u64 {
    u64::from(r.width) * u64::from(r.height)
}

fn intersect(a: DamageRect, b: DamageRect) -> Option<DamageRect> {
    let x0 = i64::from(a.x).max(i64::from(b.x));
    let y0 = i64::from(a.y).max(i64::from(b.y));
    let x1 = (i64::from(a.x) + i64::from(a.width)).min(i64::from(b.x) + i64::from(b.width));
    let y1 = (i64::from(a.y) + i64::from(a.height)).min(i64::from(b.y) + i64::from(b.height));
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(DamageRect::new(
        i32::try_from(x0).ok()?,
        i32::try_from(y0).ok()?,
        u32::try_from(x1 - x0).ok()?,
        u32::try_from(y1 - y0).ok()?,
    ))
}

fn contains(outer: DamageRect, inner: DamageRect) -> bool {
    intersect(outer, inner) == Some(inner)
}

impl Damage {
    /// Add a rectangle.
    pub(crate) fn add(&mut self, r: DamageRect) {
        if self.full {
            return;
        }
        if self.rects.len() >= MAX_RECTS {
            self.add_full();
        } else {
            self.rects.push(r);
        }
    }

    /// The whole window changed (a new size, a new surface).
    pub(crate) fn add_full(&mut self) {
        self.full = true;
        self.rects.clear();
    }

    /// Whether anything is waiting.
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        !self.full && self.rects.is_empty()
    }

    /// The regions to draw in a `size` window, and forget them: each rectangle clipped to the
    /// window, empty ones and ones inside another dropped; the whole window instead when it
    /// was marked full or when the regions cover three quarters of it.
    pub(crate) fn take(&mut self, size: Size) -> Vec<DamageRect> {
        let full = std::mem::take(&mut self.full);
        let rects = std::mem::take(&mut self.rects);
        let window = DamageRect::new(0, 0, size.width, size.height);
        if area(window) == 0 {
            return Vec::new();
        }
        if full {
            return vec![window];
        }
        let clipped: Vec<DamageRect> = rects
            .into_iter()
            .filter_map(|r| intersect(r, window))
            .collect();
        let mut out: Vec<DamageRect> = Vec::with_capacity(clipped.len());
        for (i, r) in clipped.iter().enumerate() {
            // Drop `r` if another rectangle holds it (of two equal ones, keep the first).
            let held = clipped
                .iter()
                .enumerate()
                .any(|(j, o)| j != i && contains(*o, *r) && (*o != *r || j < i));
            if !held {
                out.push(*r);
            }
        }
        let total: u64 = out.iter().map(|r| area(*r)).sum();
        if total.saturating_mul(4) >= area(window).saturating_mul(3) {
            return vec![window];
        }
        out
    }
}

/// A clipped damage rectangle (inside the window, so not negative) as a present region.
pub(crate) fn present_rect(r: DamageRect) -> PresentRect {
    PresentRect {
        x: u32::try_from(r.x).unwrap_or(0),
        y: u32::try_from(r.y).unwrap_or(0),
        width: r.width,
        height: r.height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: i32, y: i32, w: u32, h: u32) -> DamageRect {
        DamageRect::new(x, y, w, h)
    }

    /// (rectangles added, window) → regions drawn and presented.
    #[test]
    fn damage_table() {
        let size = Size::new(800, 600);
        let all = vec![r(0, 0, 800, 600)];
        let cases: Vec<(Vec<DamageRect>, Vec<DamageRect>)> = vec![
            // Nothing changed: nothing is drawn.
            (vec![], vec![]),
            // The tab strip only.
            (vec![r(0, 0, 800, 36)], vec![r(0, 0, 800, 36)]),
            // Clipped to the window; outside or empty ones dropped.
            (
                vec![r(-10, 590, 100, 50), r(900, 0, 5, 5), r(10, 10, 0, 9)],
                vec![r(0, 590, 90, 10)],
            ),
            // One inside another, and a repeated one, are drawn once.
            (
                vec![r(0, 0, 800, 76), r(10, 10, 20, 20), r(0, 0, 800, 76)],
                vec![r(0, 0, 800, 76)],
            ),
            // Disjoint rectangles stay apart.
            (
                vec![r(0, 0, 800, 36), r(0, 500, 100, 20)],
                vec![r(0, 0, 800, 36), r(0, 500, 100, 20)],
            ),
            // Most of the window: the whole window.
            (vec![r(0, 0, 800, 450)], all.clone()),
            (vec![r(0, 0, 800, 600)], all.clone()),
            // Huge coordinates do not overflow.
            (vec![r(i32::MAX, i32::MAX, u32::MAX, u32::MAX)], vec![]),
            (vec![r(i32::MIN, i32::MIN, u32::MAX, u32::MAX)], all.clone()),
        ];
        for (added, want) in cases {
            let mut d = Damage::default();
            for x in &added {
                d.add(*x);
            }
            assert_eq!(d.take(size), want, "{added:?}");
            assert!(d.is_empty(), "taken");
        }
    }

    #[test]
    fn full_and_overflow() {
        let size = Size::new(300, 200);
        let mut d = Damage::default();
        d.add_full();
        d.add(r(1, 1, 1, 1));
        assert!(!d.is_empty());
        assert_eq!(d.take(size), vec![r(0, 0, 300, 200)]);
        // More rectangles than kept: the whole window.
        for i in 0..=MAX_RECTS {
            d.add(r(i as i32, 0, 1, 1));
        }
        assert_eq!(d.take(size), vec![r(0, 0, 300, 200)]);
        // A minimised window draws nothing.
        d.add_full();
        assert_eq!(d.take(Size::new(0, 0)), vec![]);
    }

    #[test]
    fn present_regions() {
        assert_eq!(
            present_rect(r(3, 4, 5, 6)),
            PresentRect {
                x: 3,
                y: 4,
                width: 5,
                height: 6
            }
        );
    }
}
