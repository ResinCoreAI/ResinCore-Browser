//! Stroking: the outline of a stroked polyline as polygons whose union (nonzero rule, all
//! wound the same way) is the stroke: one quad per segment, a join piece at each inner
//! vertex, caps at the ends of open subpaths.

use crate::geom::{Poly, Pt};

/// `stroke-linecap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Cap {
    /// `butt`.
    #[default]
    Butt,
    /// `round`.
    Round,
    /// `square`.
    Square,
}

/// `stroke-linejoin`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Join {
    /// `miter` (and `miter-clip`, `arcs`).
    #[default]
    Miter,
    /// `round`.
    Round,
    /// `bevel`.
    Bevel,
}

/// Stroke geometry parameters.
#[derive(Clone, Copy, Debug)]
pub struct StrokeStyle {
    /// Full width.
    pub width: f64,
    /// Cap.
    pub cap: Cap,
    /// Join.
    pub join: Join,
    /// `stroke-miterlimit` (≥ 1).
    pub miter_limit: f64,
}

/// The stroke outline of `polys` as polygons; `tol` is the flattening tolerance for round
/// parts. Stops adding pieces when `budget` (points) runs out.
pub fn stroke(polys: &[Poly], st: &StrokeStyle, tol: f64, budget: &mut usize) -> Vec<Vec<Pt>> {
    let hw = st.width / 2.0;
    let mut out = Vec::new();
    if hw.is_nan() || hw <= 0.0 || !hw.is_finite() {
        return out;
    }
    // Points on a round piece.
    let round_n = (std::f64::consts::PI / (1.0 - tol.min(hw * 0.99) / hw).acos())
        .ceil()
        .clamp(8.0, 128.0) as usize;
    fn emit(poly: Vec<Pt>, out: &mut Vec<Vec<Pt>>, budget: &mut usize) {
        if poly.len() < 3 || *budget < poly.len() {
            *budget = 0;
            return;
        }
        *budget -= poly.len();
        out.push(oriented(poly));
    }
    for p in polys {
        let mut pts: Vec<Pt> = Vec::with_capacity(p.pts.len());
        for &q in &p.pts {
            if pts.last() != Some(&q) {
                pts.push(q);
            }
        }
        if p.closed && pts.len() > 1 && pts.first() == pts.last() {
            pts.pop();
        }
        if pts.len() == 1 {
            // A zero-length subpath draws a cap-shaped dot.
            let c = pts[0];
            match st.cap {
                Cap::Butt => {}
                Cap::Round => emit(circle(c, hw, round_n), &mut out, budget),
                Cap::Square => emit(
                    vec![
                        (c.0 - hw, c.1 - hw),
                        (c.0 + hw, c.1 - hw),
                        (c.0 + hw, c.1 + hw),
                        (c.0 - hw, c.1 + hw),
                    ],
                    &mut out,
                    budget,
                ),
            }
            continue;
        }
        if pts.len() < 2 {
            continue;
        }
        let closed = p.closed && pts.len() > 2;
        let n = pts.len();
        let seg_count = if closed { n } else { n - 1 };
        for i in 0..seg_count {
            let mut a = pts[i];
            let mut b = pts[(i + 1) % n];
            let Some(d) = unit(a, b) else { continue };
            if !closed && st.cap == Cap::Square {
                if i == 0 {
                    a = (a.0 - d.0 * hw, a.1 - d.1 * hw);
                }
                if i + 1 == seg_count {
                    b = (b.0 + d.0 * hw, b.1 + d.1 * hw);
                }
            }
            let nrm = (-d.1 * hw, d.0 * hw);
            emit(
                vec![
                    (a.0 + nrm.0, a.1 + nrm.1),
                    (b.0 + nrm.0, b.1 + nrm.1),
                    (b.0 - nrm.0, b.1 - nrm.1),
                    (a.0 - nrm.0, a.1 - nrm.1),
                ],
                &mut out,
                budget,
            );
            if *budget == 0 {
                return out;
            }
        }
        // Joins.
        let (first, last) = if closed { (0, n) } else { (1, n - 1) };
        for i in first..last {
            let prev = pts[(i + n - 1) % n];
            let v = pts[i];
            let next = pts[(i + 1) % n];
            let (Some(d0), Some(d1)) = (unit(prev, v), unit(v, next)) else {
                continue;
            };
            let cross = d0.0 * d1.1 - d0.1 * d1.0;
            let dot = d0.0 * d1.0 + d0.1 * d1.1;
            if cross.abs() < 1e-12 && dot > 0.0 {
                continue;
            }
            // The outer side: left normals when turning right (cross < 0).
            let s = if cross < 0.0 { 1.0 } else { -1.0 };
            let o0 = (-d0.1 * hw * s, d0.0 * hw * s);
            let o1 = (-d1.1 * hw * s, d1.0 * hw * s);
            let p0 = (v.0 + o0.0, v.1 + o0.1);
            let p1 = (v.0 + o1.0, v.1 + o1.1);
            match st.join {
                Join::Round => emit(circle(v, hw, round_n), &mut out, budget),
                Join::Bevel => emit(vec![v, p0, p1], &mut out, budget),
                Join::Miter => {
                    // Miter length / width = 1 / sin(θ/2), θ the angle between the segments.
                    let cos_theta = -dot;
                    let sin_half = ((1.0 - cos_theta) / 2.0).max(0.0).sqrt();
                    if sin_half > 1e-9 && 1.0 / sin_half <= st.miter_limit {
                        let bis = (o0.0 + o1.0, o0.1 + o1.1);
                        let bl = (bis.0 * bis.0 + bis.1 * bis.1).sqrt();
                        let len = hw / sin_half;
                        if bl > 1e-12 {
                            let m = (v.0 + bis.0 / bl * len, v.1 + bis.1 / bl * len);
                            emit(vec![v, p0, m, p1], &mut out, budget);
                            continue;
                        }
                    }
                    emit(vec![v, p0, p1], &mut out, budget);
                }
            }
            if *budget == 0 {
                return out;
            }
        }
        if !closed && st.cap == Cap::Round {
            emit(circle(pts[0], hw, round_n), &mut out, budget);
            emit(circle(pts[n - 1], hw, round_n), &mut out, budget);
        }
    }
    out
}

fn unit(a: Pt, b: Pt) -> Option<Pt> {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let l = (dx * dx + dy * dy).sqrt();
    (l > 1e-12 && l.is_finite()).then(|| (dx / l, dy / l))
}

fn circle(c: Pt, r: f64, n: usize) -> Vec<Pt> {
    (0..n)
        .map(|i| {
            let (s, co) = (i as f64 / n as f64 * std::f64::consts::TAU).sin_cos();
            (c.0 + r * co, c.1 + r * s)
        })
        .collect()
}

/// `poly` wound with positive signed area (in y-down coordinates: clockwise on screen).
fn oriented(mut poly: Vec<Pt>) -> Vec<Pt> {
    let mut area = 0.0;
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        area += a.0 * b.1 - b.0 * a.1;
    }
    if area < 0.0 {
        poly.reverse();
    }
    poly
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(cap: Cap, join: Join) -> StrokeStyle {
        StrokeStyle {
            width: 2.0,
            cap,
            join,
            miter_limit: 4.0,
        }
    }

    fn line(pts: &[Pt], closed: bool) -> Vec<Poly> {
        vec![Poly {
            pts: pts.to_vec(),
            closed,
        }]
    }

    #[test]
    fn pieces() {
        let mut b = 10_000;
        let l = line(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)], false);
        // Two quads and a miter.
        let s = stroke(&l, &st(Cap::Butt, Join::Miter), 0.1, &mut b);
        assert_eq!(s.len(), 3);
        assert_eq!(s[2].len(), 4);
        // Round caps and joins add circles.
        let s = stroke(&l, &st(Cap::Round, Join::Round), 0.1, &mut b);
        assert_eq!(s.len(), 5);
        // Closed square: four quads, four joins.
        let sq = line(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)], true);
        assert_eq!(
            stroke(&sq, &st(Cap::Butt, Join::Bevel), 0.1, &mut b).len(),
            8
        );
        // Square cap extends the ends.
        let s = stroke(
            &line(&[(0.0, 0.0), (10.0, 0.0)], false),
            &st(Cap::Square, Join::Miter),
            0.1,
            &mut b,
        );
        let xs: Vec<f64> = s[0].iter().map(|p| p.0).collect();
        assert!(xs.contains(&-1.0) && xs.contains(&11.0));
        // A dot.
        assert_eq!(
            stroke(
                &line(&[(1.0, 1.0)], false),
                &st(Cap::Round, Join::Miter),
                0.1,
                &mut b
            )
            .len(),
            1
        );
        assert!(
            stroke(
                &line(&[(1.0, 1.0)], false),
                &st(Cap::Butt, Join::Miter),
                0.1,
                &mut b
            )
            .is_empty()
        );
    }

    #[test]
    fn sharp_angles_fall_back_to_bevel() {
        let mut b = 10_000;
        let l = line(&[(0.0, 0.0), (10.0, 0.0), (0.0, 0.5)], false);
        let s = stroke(&l, &st(Cap::Butt, Join::Miter), 0.1, &mut b);
        assert_eq!(s[2].len(), 3);
    }

    #[test]
    fn budget_stops_output() {
        let mut b = 6;
        let l = line(
            &[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (20.0, 10.0)],
            false,
        );
        let s = stroke(&l, &st(Cap::Butt, Join::Miter), 0.1, &mut b);
        assert!(s.len() < 3);
        assert_eq!(b, 0);
    }
}
