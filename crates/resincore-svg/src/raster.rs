//! Scanline rasterizer: fills polygons (device pixels, y down) with the nonzero or even-odd
//! rule, four sub-scanlines per row with exact horizontal coverage, into premultiplied RGBA
//! with source-over. Every fill is charged to a work budget (active edges per sub-scanline
//! plus pixels touched) so no input can make rendering take unbounded time.

use crate::geom::{Pt, Transform};

/// Sub-scanlines per pixel row.
const SUB: usize = 4;

/// Premultiplied RGBA8 pixels, rows top to bottom.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pixmap {
    /// Width (≥ 1).
    pub width: u32,
    /// Height (≥ 1).
    pub height: u32,
    /// `width * height * 4` bytes.
    pub data: Vec<u8>,
}

impl Pixmap {
    /// A transparent pixmap.
    pub fn new(width: u32, height: u32) -> Pixmap {
        Pixmap {
            width,
            height,
            data: vec![0; width as usize * height as usize * 4],
        }
    }
}

/// Fill rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FillRule {
    /// `nonzero`.
    #[default]
    NonZero,
    /// `evenodd`.
    EvenOdd,
}

/// `spreadMethod` of a gradient.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Spread {
    /// `pad`.
    #[default]
    Pad,
    /// `reflect`.
    Reflect,
    /// `repeat`.
    Repeat,
}

/// The geometry of a gradient in its own space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GradientKind {
    /// From `(x1, y1)` to `(x2, y2)`.
    Linear {
        /// Start.
        p1: Pt,
        /// End.
        p2: Pt,
    },
    /// Centre and radius (the focal point is taken to be the centre).
    Radial {
        /// Centre.
        c: Pt,
        /// Radius.
        r: f64,
    },
}

/// A gradient ready to sample: device → gradient space, and a 256-entry premultiplied ramp.
#[derive(Clone, Debug)]
pub struct Shader {
    /// Device pixel → gradient space.
    pub inv: Transform,
    /// Geometry.
    pub kind: GradientKind,
    /// Spread.
    pub spread: Spread,
    /// Premultiplied colors at t = i / 255.
    pub ramp: Box<[[f32; 4]; 256]>,
}

impl Shader {
    fn at(&self, x: f64, y: f64) -> [f32; 4] {
        let p = self.inv.apply((x, y));
        let t = match self.kind {
            GradientKind::Linear { p1, p2 } => {
                let (dx, dy) = (p2.0 - p1.0, p2.1 - p1.1);
                let dd = dx * dx + dy * dy;
                if dd == 0.0 {
                    1.0
                } else {
                    ((p.0 - p1.0) * dx + (p.1 - p1.1) * dy) / dd
                }
            }
            GradientKind::Radial { c, r } => {
                if r <= 0.0 {
                    1.0
                } else {
                    ((p.0 - c.0).powi(2) + (p.1 - c.1).powi(2)).sqrt() / r
                }
            }
        };
        let t = if t.is_finite() { t } else { 0.0 };
        let t = match self.spread {
            Spread::Pad => t.clamp(0.0, 1.0),
            Spread::Repeat => t.rem_euclid(1.0),
            Spread::Reflect => {
                let m = t.rem_euclid(2.0);
                if m > 1.0 { 2.0 - m } else { m }
            }
        };
        self.ramp[(t * 255.0).round().clamp(0.0, 255.0) as usize]
    }
}

/// What a fill paints with.
#[derive(Clone, Debug)]
pub enum Source<'a> {
    /// A premultiplied color (0–1).
    Solid([f32; 4]),
    /// A gradient.
    Gradient(&'a Shader),
}

#[derive(Clone, Copy, Debug)]
struct Edge {
    x0: f64,
    y0: f64,
    y1: f64,
    /// dx / dy.
    slope: f64,
    dir: i32,
}

/// Fills `polys` (device pixels) into `pm` with `src` at `opacity`. Returns `false` when
/// `work` ran out (the fill is then partial and the caller stops rendering).
pub fn fill(
    pm: &mut Pixmap,
    polys: &[Vec<Pt>],
    rule: FillRule,
    src: &Source<'_>,
    opacity: f32,
    work: &mut u64,
) -> bool {
    let (w, h) = (pm.width as usize, pm.height as usize);
    if w == 0 || h == 0 || opacity <= 0.0 {
        return true;
    }
    let mut edges = Vec::new();
    let (mut minx, mut maxx, mut miny, mut maxy) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for poly in polys {
        let n = poly.len();
        if n < 2 {
            continue;
        }
        for i in 0..n {
            let a = poly[i];
            let b = poly[(i + 1) % n];
            if !(a.0.is_finite() && a.1.is_finite() && b.0.is_finite() && b.1.is_finite()) {
                continue;
            }
            if a.1 == b.1 {
                continue;
            }
            let (top, bot, dir) = if a.1 < b.1 { (a, b, 1) } else { (b, a, -1) };
            minx = minx.min(top.0.min(bot.0));
            maxx = maxx.max(top.0.max(bot.0));
            miny = miny.min(top.1);
            maxy = maxy.max(bot.1);
            edges.push(Edge {
                x0: top.0,
                y0: top.1,
                y1: bot.1,
                slope: (bot.0 - top.0) / (bot.1 - top.1),
                dir,
            });
        }
    }
    if edges.is_empty() {
        return true;
    }
    *work = work.saturating_sub(edges.len() as u64);
    edges.sort_by(|a, b| a.y0.total_cmp(&b.y0));
    let row0 = miny.floor().max(0.0) as usize;
    let row1 = (maxy.ceil().min(h as f64)).max(0.0) as usize;
    let x_lo = minx.floor().clamp(0.0, w as f64) as usize;
    let x_hi = (maxx.ceil() + 1.0).clamp(0.0, w as f64) as usize;
    if row0 >= row1 || x_lo >= x_hi {
        return true;
    }
    let mut cov = vec![0f32; x_hi - x_lo];
    let mut active: Vec<Edge> = Vec::new();
    let mut next = 0;
    let mut xs: Vec<(f64, i32)> = Vec::new();
    let wsub = 1.0 / SUB as f32;
    for row in row0..row1 {
        cov.iter_mut().for_each(|c| *c = 0.0);
        let (mut touched_lo, mut touched_hi) = (usize::MAX, 0usize);
        for k in 0..SUB {
            let sy = row as f64 + (k as f64 + 0.5) / SUB as f64;
            while next < edges.len() && edges[next].y0 <= sy {
                active.push(edges[next]);
                next += 1;
            }
            active.retain(|e| e.y1 > sy);
            let cost = active.len() as u64 + 1;
            if *work < cost {
                *work = 0;
                return false;
            }
            *work -= cost;
            xs.clear();
            for e in &active {
                if e.y0 <= sy {
                    xs.push((e.x0 + (sy - e.y0) * e.slope, e.dir));
                }
            }
            xs.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut wind = 0i32;
            for pair in xs.windows(2) {
                wind += pair[0].1;
                let inside = match rule {
                    FillRule::NonZero => wind != 0,
                    FillRule::EvenOdd => wind % 2 != 0,
                };
                if inside {
                    let a = (pair[0].0 - x_lo as f64).clamp(0.0, cov.len() as f64);
                    let b = (pair[1].0 - x_lo as f64).clamp(0.0, cov.len() as f64);
                    if b > a {
                        span(&mut cov, a, b, wsub);
                        touched_lo = touched_lo.min(a as usize);
                        touched_hi = touched_hi.max((b.ceil() as usize).min(cov.len()));
                    }
                }
            }
        }
        if touched_lo >= touched_hi {
            continue;
        }
        let cost = (touched_hi - touched_lo) as u64;
        if *work < cost {
            *work = 0;
            return false;
        }
        *work -= cost;
        let base = row * w * 4;
        for (i, &cv) in cov.iter().enumerate().take(touched_hi).skip(touched_lo) {
            let c = cv.min(1.0);
            if c <= 0.0 {
                continue;
            }
            let x = x_lo + i;
            let s = match src {
                Source::Solid(c) => *c,
                Source::Gradient(g) => g.at(x as f64 + 0.5, row as f64 + 0.5),
            };
            let a = c * opacity;
            let px = &mut pm.data[base + x * 4..base + x * 4 + 4];
            let inv = 1.0 - s[3] * a;
            for ch in 0..4 {
                let v = s[ch] * a * 255.0 + f32::from(px[ch]) * inv;
                px[ch] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    true
}

/// Adds coverage `w` over `[a, b)` (pixel units of `cov`).
fn span(cov: &mut [f32], a: f64, b: f64, w: f32) {
    let ia = a.floor() as usize;
    let ib = b.floor() as usize;
    if ia == ib {
        if let Some(c) = cov.get_mut(ia) {
            *c += (b - a) as f32 * w;
        }
        return;
    }
    if let Some(c) = cov.get_mut(ia) {
        *c += ((ia + 1) as f64 - a) as f32 * w;
    }
    for c in cov.iter_mut().take(ib).skip(ia + 1) {
        *c += w;
    }
    if let Some(c) = cov.get_mut(ib) {
        *c += (b - ib as f64) as f32 * w;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<Pt> {
        vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
    }

    fn alpha(pm: &Pixmap, x: usize, y: usize) -> u8 {
        pm.data[(y * pm.width as usize + x) * 4 + 3]
    }

    const RED: Source<'static> = Source::Solid([1.0, 0.0, 0.0, 1.0]);

    #[test]
    fn solid_and_half_covered_pixels() {
        let mut pm = Pixmap::new(4, 4);
        let mut work = 1_000_000;
        assert!(fill(
            &mut pm,
            &[rect(1.0, 1.0, 2.5, 3.0)],
            FillRule::NonZero,
            &RED,
            1.0,
            &mut work
        ));
        assert_eq!(alpha(&pm, 1, 1), 255);
        assert_eq!(alpha(&pm, 2, 1), 128);
        assert_eq!(alpha(&pm, 0, 1), 0);
        assert_eq!(alpha(&pm, 1, 3), 0);
        assert_eq!(&pm.data[(4 + 1) * 4..(4 + 1) * 4 + 4], &[255, 0, 0, 255]);
    }

    #[test]
    fn fill_rules() {
        // Two nested squares wound the same way: nonzero fills the hole, even-odd does not.
        let polys = [rect(0.0, 0.0, 6.0, 6.0), rect(2.0, 2.0, 4.0, 4.0)];
        let mut work = 1_000_000;
        let mut nz = Pixmap::new(6, 6);
        fill(&mut nz, &polys, FillRule::NonZero, &RED, 1.0, &mut work);
        let mut eo = Pixmap::new(6, 6);
        fill(&mut eo, &polys, FillRule::EvenOdd, &RED, 1.0, &mut work);
        assert_eq!(alpha(&nz, 3, 3), 255);
        assert_eq!(alpha(&eo, 3, 3), 0);
        assert_eq!(alpha(&eo, 1, 1), 255);
    }

    #[test]
    fn opacity_and_clipping_and_budget() {
        let mut pm = Pixmap::new(3, 3);
        let mut work = 1_000_000;
        fill(
            &mut pm,
            &[rect(-100.0, -100.0, 100.0, 100.0)],
            FillRule::NonZero,
            &RED,
            0.5,
            &mut work,
        );
        assert_eq!(alpha(&pm, 2, 2), 128);
        let mut none = 3;
        assert!(!fill(
            &mut pm,
            &[rect(0.0, 0.0, 3.0, 3.0)],
            FillRule::NonZero,
            &RED,
            1.0,
            &mut none
        ));
        let nan = vec![(f64::NAN, 0.0), (1.0, 1.0), (0.0, 2.0)];
        assert!(fill(
            &mut pm,
            &[nan],
            FillRule::NonZero,
            &RED,
            1.0,
            &mut work
        ));
    }

    #[test]
    fn gradients_sample_the_ramp() {
        let mut ramp = Box::new([[0f32; 4]; 256]);
        for (i, c) in ramp.iter_mut().enumerate() {
            *c = [i as f32 / 255.0, 0.0, 0.0, 1.0];
        }
        let sh = Shader {
            inv: Transform::IDENTITY,
            kind: GradientKind::Linear {
                p1: (0.0, 0.0),
                p2: (10.0, 0.0),
            },
            spread: Spread::Pad,
            ramp,
        };
        let mut pm = Pixmap::new(10, 1);
        let mut work = 1_000_000;
        fill(
            &mut pm,
            &[rect(0.0, 0.0, 10.0, 1.0)],
            FillRule::NonZero,
            &Source::Gradient(&sh),
            1.0,
            &mut work,
        );
        assert!(pm.data[0] < 20 && pm.data[9 * 4] > 235);
        let mut reflect = sh.clone();
        reflect.spread = Spread::Reflect;
        assert_eq!(reflect.at(15.0, 0.0), sh.at(5.0, 0.0));
    }
}
