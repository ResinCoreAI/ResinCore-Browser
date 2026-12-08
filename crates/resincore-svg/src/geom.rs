//! Geometry: affine transforms, the `transform` attribute, path data (`d`), basic shapes as
//! paths, and flattening curves to polylines.

use crate::parse::{Numbers, number_list};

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

/// Parses a `transform` attribute; an error makes the whole list the identity (SVG 1.1:
/// "in error", and browsers ignore the attribute).
pub fn parse_transform(s: &str) -> Transform {
    parse_transform_list(s).unwrap_or_default()
}

fn parse_transform_list(s: &str) -> Option<Transform> {
    let mut t = Transform::IDENTITY;
    let mut rest = s.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
    let mut count = 0;
    while !rest.is_empty() {
        count += 1;
        if count > 256 {
            return None;
        }
        let open = rest.find('(')?;
        let name = rest[..open].trim();
        let close = rest[open..].find(')')? + open;
        let args = number_list(&rest[open + 1..close])?;
        let m = match (name, args.as_slice()) {
            ("matrix", &[a, b, c, d, e, f]) => Transform([a, b, c, d, e, f]),
            ("translate", &[x]) => Transform::translate(x, 0.0),
            ("translate", &[x, y]) => Transform::translate(x, y),
            ("scale", &[x]) => Transform::scale(x, x),
            ("scale", &[x, y]) => Transform::scale(x, y),
            ("rotate", &[a]) => rotate(a),
            ("rotate", &[a, cx, cy]) => Transform::translate(cx, cy)
                .then(&rotate(a))
                .then(&Transform::translate(-cx, -cy)),
            ("skewX", &[a]) => Transform([1.0, 0.0, a.to_radians().tan(), 1.0, 0.0, 0.0]),
            ("skewY", &[a]) => Transform([1.0, a.to_radians().tan(), 0.0, 1.0, 0.0, 0.0]),
            _ => return None,
        };
        t = t.then(&m);
        rest = rest[close + 1..].trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
    }
    t.is_finite().then_some(t)
}

fn rotate(deg: f64) -> Transform {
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

/// Parses path data into absolute segments (arcs become cubics). Stops at the first error,
/// keeping what came before (SVG 2 §9.5.4). At most `max` segments are produced.
pub fn parse_path(d: &str, max: usize) -> Vec<Seg> {
    let mut out = Vec::new();
    let mut n = Numbers::new(d);
    let mut cur: Pt = (0.0, 0.0);
    let mut start: Pt = (0.0, 0.0);
    // Last control point of a cubic / quadratic, for S and T.
    let mut last_c: Option<Pt> = None;
    let mut last_q: Option<Pt> = None;
    let mut cmd: Option<u8> = None;
    let mut first = true;
    loop {
        if out.len() >= max {
            break;
        }
        n.skip_separators();
        let c = match n.peek() {
            None => break,
            Some(c) if c.is_ascii_alphabetic() => {
                n.bump();
                c
            }
            Some(_) => match cmd {
                // Implicit repetition; after M it is L.
                Some(b'M') => b'L',
                Some(b'm') => b'l',
                Some(c) if !matches!(c, b'Z' | b'z') => c,
                _ => break,
            },
        };
        if first && !matches!(c, b'M' | b'm') {
            break;
        }
        first = false;
        cmd = Some(c);
        let rel = c.is_ascii_lowercase();
        let base = if rel { cur } else { (0.0, 0.0) };
        let pt = |n: &mut Numbers| -> Option<Pt> {
            let x = n.number()?;
            let y = n.number()?;
            Some((base.0 + x, base.1 + y))
        };
        let ok = (|| -> Option<()> {
            match c.to_ascii_uppercase() {
                b'M' => {
                    let p = pt(&mut n)?;
                    out.push(Seg::Move(p));
                    cur = p;
                    start = p;
                    last_c = None;
                    last_q = None;
                }
                b'L' => {
                    let p = pt(&mut n)?;
                    out.push(Seg::Line(p));
                    cur = p;
                    last_c = None;
                    last_q = None;
                }
                b'H' => {
                    let x = n.number()? + base.0;
                    cur = (x, cur.1);
                    out.push(Seg::Line(cur));
                    last_c = None;
                    last_q = None;
                }
                b'V' => {
                    let y = n.number()? + base.1;
                    cur = (cur.0, y);
                    out.push(Seg::Line(cur));
                    last_c = None;
                    last_q = None;
                }
                b'C' => {
                    let c1 = pt(&mut n)?;
                    let c2 = pt(&mut n)?;
                    let p = pt(&mut n)?;
                    out.push(Seg::Cubic(c1, c2, p));
                    cur = p;
                    last_c = Some(c2);
                    last_q = None;
                }
                b'S' => {
                    let c1 = last_c.map_or(cur, |c| (2.0 * cur.0 - c.0, 2.0 * cur.1 - c.1));
                    let c2 = pt(&mut n)?;
                    let p = pt(&mut n)?;
                    out.push(Seg::Cubic(c1, c2, p));
                    cur = p;
                    last_c = Some(c2);
                    last_q = None;
                }
                b'Q' => {
                    let c1 = pt(&mut n)?;
                    let p = pt(&mut n)?;
                    out.push(Seg::Quad(c1, p));
                    cur = p;
                    last_q = Some(c1);
                    last_c = None;
                }
                b'T' => {
                    let c1 = last_q.map_or(cur, |c| (2.0 * cur.0 - c.0, 2.0 * cur.1 - c.1));
                    let p = pt(&mut n)?;
                    out.push(Seg::Quad(c1, p));
                    cur = p;
                    last_q = Some(c1);
                    last_c = None;
                }
                b'A' => {
                    let rx = n.number()?;
                    let ry = n.number()?;
                    let rot = n.number()?;
                    let large = n.flag()?;
                    let sweep = n.flag()?;
                    let p = pt(&mut n)?;
                    arc(&mut out, cur, rx, ry, rot, large, sweep, p);
                    cur = p;
                    last_c = None;
                    last_q = None;
                }
                b'Z' => {
                    out.push(Seg::Close);
                    cur = start;
                    last_c = None;
                    last_q = None;
                }
                _ => return None,
            }
            Some(())
        })();
        if ok.is_none() {
            break;
        }
    }
    out.truncate(max);
    out
}

/// Appends an elliptical arc from `p0` to `p1` as cubics (SVG 2 appendix B.2.4).
#[allow(clippy::too_many_arguments)]
fn arc(out: &mut Vec<Seg>, p0: Pt, rx: f64, ry: f64, rot: f64, large: bool, sweep: bool, p1: Pt) {
    if p0 == p1 {
        return;
    }
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if rx == 0.0 || ry == 0.0 || !rx.is_finite() || !ry.is_finite() {
        out.push(Seg::Line(p1));
        return;
    }
    let (s, c) = rot.to_radians().sin_cos();
    let dx = (p0.0 - p1.0) / 2.0;
    let dy = (p0.1 - p1.1) / 2.0;
    let x1 = c * dx + s * dy;
    let y1 = -s * dx + c * dy;
    let lambda = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry);
    if lambda > 1.0 {
        let k = lambda.sqrt();
        rx *= k;
        ry *= k;
    }
    let num = rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1;
    let den = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let mut co = if den == 0.0 {
        0.0
    } else {
        (num / den).max(0.0).sqrt()
    };
    if large == sweep {
        co = -co;
    }
    let cx1 = co * rx * y1 / ry;
    let cy1 = -co * ry * x1 / rx;
    let cx = c * cx1 - s * cy1 + (p0.0 + p1.0) / 2.0;
    let cy = s * cx1 + c * cy1 + (p0.1 + p1.1) / 2.0;
    let angle = |ux: f64, uy: f64, vx: f64, vy: f64| {
        let a = (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
        if a.is_finite() { a } else { 0.0 }
    };
    let ux = (x1 - cx1) / rx;
    let uy = (y1 - cy1) / ry;
    let vx = (-x1 - cx1) / rx;
    let vy = (-y1 - cy1) / ry;
    let theta = angle(1.0, 0.0, ux, uy);
    let mut delta = angle(ux, uy, vx, vy);
    let tau = std::f64::consts::TAU;
    if !sweep && delta > 0.0 {
        delta -= tau;
    } else if sweep && delta < 0.0 {
        delta += tau;
    }
    let n = (delta.abs() / (std::f64::consts::FRAC_PI_2))
        .ceil()
        .clamp(1.0, 4.0) as usize;
    let step = delta / n as f64;
    let k = 4.0 / 3.0 * (step / 4.0).tan();
    let point = |t: f64| {
        let (st, ct) = t.sin_cos();
        (
            cx + rx * ct * c - ry * st * s,
            cy + rx * ct * s + ry * st * c,
        )
    };
    let deriv = |t: f64| {
        let (st, ct) = t.sin_cos();
        (-rx * st * c - ry * ct * s, -rx * st * s + ry * ct * c)
    };
    let mut t = theta;
    for i in 0..n {
        let t2 = t + step;
        let a = point(t);
        let b = if i + 1 == n { p1 } else { point(t2) };
        let da = deriv(t);
        let db = deriv(t2);
        out.push(Seg::Cubic(
            (a.0 + k * da.0, a.1 + k * da.1),
            (b.0 - k * db.0, b.1 - k * db.1),
            b,
        ));
        t = t2;
    }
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

/// `points` of `polyline` / `polygon` as a path (an odd trailing number is dropped).
pub fn points_path(points: &str, close: bool, max: usize) -> Vec<Seg> {
    let mut n = Numbers::new(points);
    let mut out = Vec::new();
    while out.len() < max {
        let (Some(x), Some(y)) = (n.number(), n.number()) else {
            break;
        };
        out.push(if out.is_empty() {
            Seg::Move((x, y))
        } else {
            Seg::Line((x, y))
        });
    }
    if close && !out.is_empty() {
        out.push(Seg::Close);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Pt, b: Pt) -> bool {
        (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6
    }

    #[test]
    fn transforms() {
        let t = parse_transform("translate(10,20) scale(2)");
        assert!(close(t.apply((1.0, 1.0)), (12.0, 22.0)));
        let r = parse_transform("rotate(90 10 10)");
        assert!(close(r.apply((20.0, 10.0)), (10.0, 20.0)));
        assert_eq!(parse_transform("scale(1,2,3)"), Transform::IDENTITY);
        assert_eq!(parse_transform("bogus(1)"), Transform::IDENTITY);
        let m = parse_transform("matrix(2 0 0 4 1 1)");
        let i = m.invert().unwrap();
        assert!(close(i.apply(m.apply((3.0, 5.0))), (3.0, 5.0)));
        assert!(parse_transform("scale(0)").invert().is_none());
    }

    #[test]
    fn path_commands() {
        let p = parse_path("M10 10h5v5H10zm1-1l2 2", 100);
        assert_eq!(
            p,
            vec![
                Seg::Move((10.0, 10.0)),
                Seg::Line((15.0, 10.0)),
                Seg::Line((15.0, 15.0)),
                Seg::Line((10.0, 15.0)),
                Seg::Close,
                Seg::Move((11.0, 9.0)),
                Seg::Line((13.0, 11.0)),
            ]
        );
        // Implicit lineto after moveto; compact numbers; error stops but keeps the prefix.
        let p = parse_path("M0,0 1.5.5-1-1 L x", 100);
        assert_eq!(p.len(), 3);
        assert!(parse_path("L1 1", 10).is_empty());
        assert_eq!(parse_path("M0 0L1 1L2 2", 2).len(), 2);
        // Arcs with compact flags.
        let p = parse_path("M0 0a5 5 0 1010 0", 100);
        assert!(matches!(p.last(), Some(Seg::Cubic(_, _, e)) if close(*e, (10.0, 0.0))));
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
