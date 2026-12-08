//! Geometry: affine transforms, path segments, basic shapes as paths, and flattening curves
//! to polylines.

/// A point.
pub type Pt = (f64, f64);

/// An affine transform `[a b c d e f]`: `x' = a x + c y + e`, `y' = b x + d y + f`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform(pub [f64; 6]);

impl Default for Transform {
    fn default() -> Self {
        Transform::IDENTITY
    }
}

impl Transform {
    /// The identity.
    pub const IDENTITY: Transform = Transform([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    /// A translation.
    pub fn translate(x: f64, y: f64) -> Transform {
        Transform([1.0, 0.0, 0.0, 1.0, x, y])
    }

    /// A scale.
    pub fn scale(x: f64, y: f64) -> Transform {
        Transform([x, 0.0, 0.0, y, 0.0, 0.0])
    }

    /// `self` applied after `inner` (`self * inner`): maps through `inner` first.
    pub fn then(&self, inner: &Transform) -> Transform {
        let [a, b, c, d, e, f] = self.0;
        let [a2, b2, c2, d2, e2, f2] = inner.0;
        Transform([
            a * a2 + c * b2,
            b * a2 + d * b2,
            a * c2 + c * d2,
            b * c2 + d * d2,
            a * e2 + c * f2 + e,
            b * e2 + d * f2 + f,
        ])
    }

    /// Maps a point.
    pub fn apply(&self, (x, y): Pt) -> Pt {
        let [a, b, c, d, e, f] = self.0;
        (a * x + c * y + e, b * x + d * y + f)
    }

    /// The inverse, `None` when singular or not finite.
    pub fn invert(&self) -> Option<Transform> {
        let [a, b, c, d, e, f] = self.0;
        let det = a * d - b * c;
        if !det.is_finite() || det.abs() < 1e-12 {
            return None;
        }
        let t = Transform([
            d / det,
            -b / det,
            -c / det,
            a / det,
            (c * f - d * e) / det,
            (b * e - a * f) / det,
        ]);
        t.0.iter().all(|v| v.is_finite()).then_some(t)
    }

    /// The largest factor a length is scaled by (for flattening tolerance).
    pub fn max_scale(&self) -> f64 {
        let [a, b, c, d, ..] = self.0;
        let s = (a * a + b * b).max(c * c + d * d).sqrt();
        if s.is_finite() { s } else { 0.0 }
    }

    /// Whether every entry is finite.
    pub fn is_finite(&self) -> bool {
        self.0.iter().all(|v| v.is_finite())
    }
}

/// A rotation by `deg` degrees (positive turns +x towards +y).
pub fn rotate(deg: f64) -> Transform {
    let (s, c) = deg.to_radians().sin_cos();
    Transform([c, s, -s, c, 0.0, 0.0])
}

/// One absolute path segment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seg {
    /// Start a subpath.
    Move(Pt),
    /// Straight line.
    Line(Pt),
    /// Quadratic Bézier: control, end.
    Quad(Pt, Pt),
    /// Cubic Bézier: two controls, end.
    Cubic(Pt, Pt, Pt),
    /// Close the subpath.
    Close,
}

/// A polyline; `closed` when its subpath ended with `Z`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Poly {
    /// Points.
    pub pts: Vec<Pt>,
    /// Closed with `Z`.
    pub closed: bool,
}

/// Flattens `segs` into polylines with chords within `tol` (in the same units as the
/// points). `budget` is decremented per point produced; flattening stops at zero.
pub fn flatten(segs: &[Seg], tol: f64, budget: &mut usize) -> Vec<Poly> {
    let tol = if tol.is_finite() && tol > 1e-6 {
        tol
    } else {
        1e-6
    };
    let mut out: Vec<Poly> = Vec::new();
    let mut cur = Poly::default();
    let mut pos: Pt = (0.0, 0.0);
    let mut start: Pt = (0.0, 0.0);
    let push = |cur: &mut Poly, p: Pt, budget: &mut usize| {
        if *budget > 0 {
            *budget -= 1;
            cur.pts.push(p);
        }
    };
    for s in segs {
        if *budget == 0 {
            break;
        }
        match *s {
            Seg::Move(p) => {
                if !cur.pts.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                push(&mut cur, p, budget);
                pos = p;
                start = p;
            }
            Seg::Line(p) => {
                if cur.pts.is_empty() {
                    push(&mut cur, pos, budget);
                }
                push(&mut cur, p, budget);
                pos = p;
            }
            Seg::Quad(c, p) => {
                if cur.pts.is_empty() {
                    push(&mut cur, pos, budget);
                }
                let dd = dist(mid(pos, p), c);
                let n = steps(dd, tol);
                for i in 1..=n {
                    let t = i as f64 / n as f64;
                    let u = 1.0 - t;
                    push(
                        &mut cur,
                        (
                            u * u * pos.0 + 2.0 * u * t * c.0 + t * t * p.0,
                            u * u * pos.1 + 2.0 * u * t * c.1 + t * t * p.1,
                        ),
                        budget,
                    );
                }
                pos = p;
            }
            Seg::Cubic(c1, c2, p) => {
                if cur.pts.is_empty() {
                    push(&mut cur, pos, budget);
                }
                let dd = dist(
                    (pos.0 - 2.0 * c1.0 + c2.0, pos.1 - 2.0 * c1.1 + c2.1),
                    (0.0, 0.0),
                )
                .max(dist(
                    (c1.0 - 2.0 * c2.0 + p.0, c1.1 - 2.0 * c2.1 + p.1),
                    (0.0, 0.0),
                )) * 0.75;
                let n = steps(dd, tol);
                for i in 1..=n {
                    let t = i as f64 / n as f64;
                    let u = 1.0 - t;
                    let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
                    push(
                        &mut cur,
                        (
                            a * pos.0 + b * c1.0 + c * c2.0 + d * p.0,
                            a * pos.1 + b * c1.1 + c * c2.1 + d * p.1,
                        ),
                        budget,
                    );
                }
                pos = p;
            }
            Seg::Close => {
                if !cur.pts.is_empty() {
                    cur.closed = true;
                    out.push(std::mem::take(&mut cur));
                }
                pos = start;
                // A segment after Z starts a new subpath at the start point.
                push(&mut cur, start, budget);
            }
        }
    }
    if cur.pts.len() > 1 || (cur.pts.len() == 1 && !matches!(segs.last(), Some(Seg::Close))) {
        out.push(cur);
    }
    out
}

fn mid(a: Pt, b: Pt) -> Pt {
    ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0)
}

fn dist(a: Pt, b: Pt) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

/// Chords for a curve whose control polygon deviates `dd` from its chord.
fn steps(dd: f64, tol: f64) -> usize {
    let n = (dd / tol).sqrt().ceil();
    if n.is_finite() {
        (n as usize).clamp(1, 256)
    } else {
        1
    }
}

/// `rect` as a path (`rx`/`ry` already resolved, clamped to half the sides).
pub fn rect_path(x: f64, y: f64, w: f64, h: f64, rx: f64, ry: f64) -> Vec<Seg> {
    if rx <= 0.0 || ry <= 0.0 {
        return vec![
            Seg::Move((x, y)),
            Seg::Line((x + w, y)),
            Seg::Line((x + w, y + h)),
            Seg::Line((x, y + h)),
            Seg::Close,
        ];
    }
    let k = 0.552_284_749_830_793_6;
    let (kx, ky) = (rx * k, ry * k);
    let (r, b) = (x + w, y + h);
    vec![
        Seg::Move((x + rx, y)),
        Seg::Line((r - rx, y)),
        Seg::Cubic((r - rx + kx, y), (r, y + ry - ky), (r, y + ry)),
        Seg::Line((r, b - ry)),
        Seg::Cubic((r, b - ry + ky), (r - rx + kx, b), (r - rx, b)),
        Seg::Line((x + rx, b)),
        Seg::Cubic((x + rx - kx, b), (x, b - ry + ky), (x, b - ry)),
        Seg::Line((x, y + ry)),
        Seg::Cubic((x, y + ry - ky), (x + rx - kx, y), (x + rx, y)),
        Seg::Close,
    ]
}

/// An ellipse (or circle) as a path.
pub fn ellipse_path(cx: f64, cy: f64, rx: f64, ry: f64) -> Vec<Seg> {
    let k = 0.552_284_749_830_793_6;
    let (kx, ky) = (rx * k, ry * k);
    vec![
        Seg::Move((cx + rx, cy)),
        Seg::Cubic((cx + rx, cy + ky), (cx + kx, cy + ry), (cx, cy + ry)),
        Seg::Cubic((cx - kx, cy + ry), (cx - rx, cy + ky), (cx - rx, cy)),
        Seg::Cubic((cx - rx, cy - ky), (cx - kx, cy - ry), (cx, cy - ry)),
        Seg::Cubic((cx + kx, cy - ry), (cx + rx, cy - ky), (cx + rx, cy)),
        Seg::Close,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Pt, b: Pt) -> bool {
        (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6
    }

    #[test]
    fn transforms() {
        let t = Transform::translate(10.0, 20.0).then(&Transform::scale(2.0, 2.0));
        assert!(close(t.apply((1.0, 1.0)), (12.0, 22.0)));
        let r = rotate(90.0);
        assert!(close(r.apply((1.0, 0.0)), (0.0, 1.0)));
        let m = Transform([2.0, 0.0, 0.0, 4.0, 1.0, 1.0]);
        let i = m.invert().unwrap();
        assert!(close(i.apply(m.apply((3.0, 5.0))), (3.0, 5.0)));
        assert!(Transform::scale(0.0, 0.0).invert().is_none());
    }

    #[test]
    fn flattening() {
        let mut budget = 10_000;
        let polys = flatten(&ellipse_path(0.0, 0.0, 10.0, 10.0), 0.1, &mut budget);
        assert_eq!(polys.len(), 1);
        assert!(polys[0].closed);
        for p in &polys[0].pts {
            let r = (p.0 * p.0 + p.1 * p.1).sqrt();
            assert!((r - 10.0).abs() < 0.2, "{r}");
        }
        let mut tiny = 3;
        let polys = flatten(&ellipse_path(0.0, 0.0, 10.0, 10.0), 0.1, &mut tiny);
        assert_eq!(polys[0].pts.len(), 3);
        assert_eq!(tiny, 0);
    }
}
