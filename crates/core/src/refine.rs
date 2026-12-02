//! Refinement: the fitted curves moved onto the measured edge samples.
//!
//! The fit works on smoothed samples (Taubin smoothing, needed to find corners and to keep
//! staircases out of the curves), and kurbo stops as soon as the curve is within tolerance:
//! both leave a small, often one-sided offset (a straight edge a quarter of a pixel off).
//! Here every curve keeps its segments (same node count) and only its control points move,
//! by Gauss–Newton on the distance from the raw samples (sub-pixel positions measured from
//! the anti-aliased coverage) to the curve along its normal:
//! - free-form chains: joints and handles, curve ends fixed (they are shared junctions),
//!   smooth joints kept smooth, damped so that a short segment cannot chase a staircase;
//! - circles, ellipses and rectangles: their parameters, on the signed distance.
//!
//! A curve takes the result only when it is closer to its samples and has no new loop.

use crate::doc::Prim;
use crate::fit::{FitOpts, Fitted, backtrack, prim_segs, samples};
use crate::segment::Seg;
use crate::topo::{OUT, Topo};
use crate::tune::tune;
use kurbo::{CubicBez, Line, ParamCurve, ParamCurveNearest, PathSeg, Point, QuadBez, Vec2};
use rayon::prelude::*;

/// Refines every inner curve of `f` in place; `rounds` Gauss–Newton rounds (0: nothing).
/// `colour(r)` is region `r`'s colour (OKLab, premultiplied alpha).
pub fn refine(
    f: &mut Fitted,
    topo: &Topo,
    seg: &Seg,
    o: &FitOpts,
    rounds: usize,
    colour: impl Fn(u32) -> [f32; 4] + Sync,
) {
    if rounds == 0 {
        return;
    }
    let res: Vec<Option<(Vec<PathSeg>, Option<Prim>)>> = topo
        .curves
        .par_iter()
        .zip(f.segs.par_iter())
        .zip(f.prims.par_iter())
        .map(|((c, segs), prim)| {
            if c.left == OUT || c.right == OUT || segs.is_empty() {
                return None;
            }
            // Between close colours (shading cut into flat steps) the boundary is not an edge
            // of the image and the measured sub-pixel position is noise.
            let (a, b) = (colour(c.left), colour(c.right));
            let contrast = (0..4).map(|k| (a[k] - b[k]).powi(2)).sum::<f32>().sqrt();
            if (contrast as f64) < tune("refine.min_contrast", 0.3) {
                return None;
            }
            let (raw, _, _) = samples(c, seg, o);
            match prim {
                Some(_) if tune("refine.prims", 1.0) == 0.0 => None,
                Some(p) => {
                    refine_prim(*p, &raw, o.tol, rounds).map(|p| (prim_segs(p, o.tol), Some(p)))
                }
                None => refine_chain(segs, &raw, c.closed, o.tol, rounds).map(|s| (s, None)),
            }
        })
        .collect();
    for (i, r) in res.into_iter().enumerate() {
        if let Some((s, p)) = r {
            f.segs[i] = s;
            f.prims[i] = p;
        }
    }
}

/// Root mean square of the values.
fn rms(v: impl Iterator<Item = f64>) -> f64 {
    let (s, n) = v.fold((0.0, 0usize), |(s, n), x| (s + x * x, n + 1));
    if n == 0 { 0.0 } else { (s / n as f64).sqrt() }
}

// ---------------------------------------------------------------------------------------
// Primitives

fn params(p: Prim) -> Vec<f64> {
    match p {
        Prim::Circle { c, r } => vec![c.x, c.y, r],
        Prim::Ellipse { c, rx, ry, rot } => vec![c.x, c.y, rx, ry, rot],
        Prim::Rect { c, w, h, rot, r } => vec![c.x, c.y, w, h, rot, r],
    }
}

fn with_params(p: Prim, v: &[f64]) -> Prim {
    let c = Point::new(v[0], v[1]);
    match p {
        Prim::Circle { .. } => Prim::Circle { c, r: v[2] },
        Prim::Ellipse { .. } => Prim::Ellipse {
            c,
            rx: v[2],
            ry: v[3],
            rot: v[4],
        },
        Prim::Rect { .. } => Prim::Rect {
            c,
            w: v[2],
            h: v[3],
            rot: v[4],
            r: v[5].max(0.0),
        },
    }
}

/// Levenberg–Marquardt on the signed distance. An upright figure stays upright and a sharp
/// rectangle stays sharp (the simplest model was chosen on purpose).
pub(crate) fn refine_prim(p: Prim, raw: &[Point], tol: f64, rounds: usize) -> Option<Prim> {
    let x0 = params(p);
    let n = x0.len();
    let free: Vec<bool> = (0..n)
        .map(|i| match p {
            Prim::Ellipse { rot, .. } if i == 4 => rot != 0.0,
            Prim::Rect { rot, .. } if i == 4 => rot != 0.0,
            Prim::Rect { r, .. } if i == 5 => r != 0.0,
            _ => true,
        })
        .collect();
    // Samples far from the figure are not on it (junction effects): left out.
    let pts: Vec<Point> = raw
        .iter()
        .copied()
        .filter(|&q| p.sdf(q).abs() < 1.5)
        .collect();
    if pts.len() < 8 {
        return None;
    }
    let cost = |x: &[f64]| rms(pts.iter().map(|&q| with_params(p, x).sdf(q)));
    let before = cost(&x0);
    let mut x = x0.clone();
    let mut damp = 1e-3;
    for _ in 0..rounds * 4 {
        // Normal equations with a numerical Jacobian.
        let mut jtj = vec![vec![0.0; n]; n];
        let mut jtr = vec![0.0; n];
        let cur = with_params(p, &x);
        for &q in &pts {
            let r = cur.sdf(q);
            let mut j = vec![0.0; n];
            for (k, jk) in j.iter_mut().enumerate() {
                if free[k] {
                    let mut y = x.clone();
                    y[k] += 1e-5;
                    *jk = (with_params(p, &y).sdf(q) - r) / 1e-5;
                }
            }
            for a in 0..n {
                jtr[a] += j[a] * r;
                for b in 0..n {
                    jtj[a][b] += j[a] * j[b];
                }
            }
        }
        for a in 0..n {
            jtj[a][a] = if free[a] {
                jtj[a][a] * (1.0 + damp) + 1e-9
            } else {
                1.0
            };
            if !free[a] {
                jtr[a] = 0.0;
            }
        }
        let Some(step) = solve(jtj, jtr) else {
            break;
        };
        let y: Vec<f64> = x.iter().zip(&step).map(|(a, s)| a - s).collect();
        if cost(&y) < cost(&x) {
            x = y;
            damp = (damp * 0.3).max(1e-6);
        } else {
            damp *= 10.0;
        }
    }
    let after = cost(&x);
    // Small moves only: a refinement, not a different figure.
    let moved = x
        .iter()
        .zip(&x0)
        .take(4)
        .any(|(a, b)| (a - b).abs() > tol.max(0.5) * 2.0);
    (after < before * 0.98 && !moved).then(|| with_params(p, &x))
}

/// Gaussian elimination with partial pivoting.
fn solve(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Option<Vec<f64>> {
    let n = b.len();
    for c in 0..n {
        let piv = (c..n).max_by(|&i, &j| a[i][c].abs().total_cmp(&a[j][c].abs()))?;
        if a[piv][c].abs() < 1e-12 {
            return None;
        }
        a.swap(c, piv);
        b.swap(c, piv);
        for r in c + 1..n {
            let f = a[r][c] / a[c][c];
            for k in c..n {
                a[r][k] -= f * a[c][k];
            }
            b[r] -= f * b[c];
        }
    }
    let mut x = vec![0.0; n];
    for c in (0..n).rev() {
        let s: f64 = (c + 1..n).map(|k| a[c][k] * x[k]).sum();
        x[c] = (b[c] - s) / a[c][c];
    }
    Some(x)
}

// ---------------------------------------------------------------------------------------
// Free-form chains

/// Control points shared between segments: `seg[j]` lists the indices into `pts` of segment
/// `j`'s control points, in order.
struct Chain {
    pts: Vec<Point>,
    seg: Vec<Vec<usize>>,
    fixed: Vec<bool>,
}

impl Chain {
    fn new(segs: &[PathSeg], closed: bool) -> Self {
        let mut pts = vec![segs[0].start()];
        let mut seg = Vec::with_capacity(segs.len());
        for (j, s) in segs.iter().enumerate() {
            let a = pts.len() - 1;
            let mid: Vec<Point> = match *s {
                PathSeg::Line(_) => vec![],
                PathSeg::Quad(q) => vec![q.p1],
                PathSeg::Cubic(c) => vec![c.p1, c.p2],
            };
            let mut idx = vec![a];
            for m in mid {
                pts.push(m);
                idx.push(pts.len() - 1);
            }
            if closed && j == segs.len() - 1 {
                idx.push(0);
            } else {
                pts.push(s.end());
                idx.push(pts.len() - 1);
            }
            seg.push(idx);
        }
        let mut fixed = vec![false; pts.len()];
        if !closed {
            fixed[0] = true;
            fixed[pts.len() - 1] = true;
        }
        Self { pts, seg, fixed }
    }

    fn path_seg(&self, j: usize) -> PathSeg {
        let p = |k: usize| self.pts[self.seg[j][k]];
        match self.seg[j].len() {
            2 => PathSeg::Line(Line::new(p(0), p(1))),
            3 => PathSeg::Quad(QuadBez::new(p(0), p(1), p(2))),
            _ => PathSeg::Cubic(CubicBez::new(p(0), p(1), p(2), p(3))),
        }
    }

    fn segs(&self) -> Vec<PathSeg> {
        (0..self.seg.len()).map(|j| self.path_seg(j)).collect()
    }

    /// Tangent directions arriving at and leaving the joint between segments `a` and `b`.
    fn tangents(&self, a: usize, b: usize) -> (Vec2, Vec2) {
        let (sa, sb) = (&self.seg[a], &self.seg[b]);
        let j = self.pts[sa[sa.len() - 1]];
        let back = sa[..sa.len() - 1]
            .iter()
            .rev()
            .map(|&k| j - self.pts[k])
            .find(|v| v.hypot2() > 1e-12)
            .unwrap_or(Vec2::ZERO);
        let fwd = sb[1..]
            .iter()
            .map(|&k| self.pts[k] - j)
            .find(|v| v.hypot2() > 1e-12)
            .unwrap_or(Vec2::ZERO);
        (back, fwd)
    }
}

/// Bernstein weights of a segment of degree `len - 1` at `t`, and of its derivative.
fn basis(len: usize, t: f64) -> ([f64; 4], [f64; 4]) {
    let u = 1.0 - t;
    match len {
        2 => ([u, t, 0.0, 0.0], [-1.0, 1.0, 0.0, 0.0]),
        3 => (
            [u * u, 2.0 * u * t, t * t, 0.0],
            [-2.0 * u, 2.0 * (u - t), 2.0 * t, 0.0],
        ),
        _ => (
            [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t],
            [
                -3.0 * u * u,
                3.0 * u * (u - 2.0 * t),
                3.0 * t * (2.0 * u - t),
                3.0 * t * t,
            ],
        ),
    }
}

struct Obs {
    seg: usize,
    t: f64,
    dist: f64,
}

/// Nearest segment and parameter for each sample; samples follow the curve, so the search
/// stays near the previous match.
fn project(segs: &[PathSeg], raw: &[Point], closed: bool) -> Vec<Obs> {
    let m = segs.len();
    let near = |j: usize, q: Point| {
        let r = segs[j].nearest(q, 1e-6);
        Obs {
            seg: j,
            t: r.t,
            dist: r.distance_sq.sqrt(),
        }
    };
    let mut out: Vec<Obs> = Vec::with_capacity(raw.len());
    let mut cur: Option<usize> = None;
    for &q in raw {
        let cand: Vec<usize> = match cur {
            None => (0..m).collect(),
            Some(c) if closed => (0..4).map(|d| (c + m - 1 + d) % m).collect(),
            Some(c) => (c.max(1) - 1..(c + 3).min(m)).collect(),
        };
        let best = cand
            .into_iter()
            .map(|j| near(j, q))
            .min_by(|a, b| a.dist.total_cmp(&b.dist))
            .expect("segments");
        cur = Some(best.seg);
        out.push(best);
    }
    out
}

fn refine_chain(
    segs: &[PathSeg],
    raw: &[Point],
    closed: bool,
    tol: f64,
    rounds: usize,
) -> Option<Vec<PathSeg>> {
    // Open curves: the first and last samples are the fixed end points.
    let raw = if closed {
        raw
    } else {
        raw.get(1..raw.len().saturating_sub(1))?
    };
    if raw.len() < 4 {
        return None;
    }
    let mut ch = Chain::new(segs, closed);
    let start = ch.pts.clone();
    let m = ch.seg.len();
    // Joints between consecutive segments, and which ones are smooth.
    let joints: Vec<(usize, usize)> = (0..m)
        .filter_map(|b| {
            if b > 0 {
                Some((b - 1, b))
            } else if closed && m > 1 {
                Some((m - 1, 0))
            } else {
                None
            }
        })
        .collect();
    let smooth: Vec<bool> = joints
        .iter()
        .map(|&(a, b)| {
            let (u, v) = ch.tangents(a, b);
            u.hypot2() > 1e-12
                && v.hypot2() > 1e-12
                && u.cross(v).atan2(u.dot(v)).abs() < 3f64.to_radians()
        })
        .collect();
    let damp = tune("refine.damp", 0.5);
    let max_move = tol.max(0.5);
    let before = rms(project(segs, raw, closed).iter().map(|o| o.dist));
    // Samples scattered far around the curve are texture, not an edge to follow.
    if before > tune("refine.max_rms", 0.6) {
        return None;
    }
    let n = ch.pts.len();
    for _ in 0..rounds {
        let cur = ch.segs();
        let obs = project(&cur, raw, closed);
        // Residual along the normal, normal, weights.
        let data: Vec<(f64, Vec2, [f64; 4])> = obs
            .iter()
            .zip(raw)
            .map(|(o, &q)| {
                let idx = &ch.seg[o.seg];
                let (w, dw) = basis(idx.len(), o.t);
                let mut p = Vec2::ZERO;
                let mut d = Vec2::ZERO;
                for (k, &i) in idx.iter().enumerate() {
                    p += ch.pts[i].to_vec2() * w[k];
                    d += ch.pts[i].to_vec2() * dw[k];
                }
                let nrm = if d.hypot2() > 1e-12 {
                    Vec2::new(-d.y, d.x).normalize()
                } else {
                    (q.to_vec2() - p).normalize()
                };
                let nrm = if nrm.is_finite() { nrm } else { Vec2::ZERO };
                ((q.to_vec2() - p).dot(nrm), nrm, w)
            })
            .collect();
        // Which observations each control point weighs on.
        let mut by_pt: Vec<Vec<(usize, f64)>> = vec![Vec::new(); n];
        for (k, o) in obs.iter().enumerate() {
            for (s, &i) in ch.seg[o.seg].iter().enumerate() {
                let w = data[k].2[s];
                if w > 1e-9 && !ch.fixed[i] {
                    by_pt[i].push((k, w));
                }
            }
        }
        // Block Gauss–Seidel on the damped normal equations.
        let mut delta = vec![Vec2::ZERO; n];
        let mut pred = vec![0.0; obs.len()];
        for _ in 0..12 {
            for i in 0..n {
                if by_pt[i].is_empty() {
                    continue;
                }
                let (mut a, mut b, mut c) = (damp, 0.0, damp);
                let mut rhs = Vec2::ZERO;
                for &(k, w) in &by_pt[i] {
                    let (r, nm, _) = data[k];
                    let other = pred[k] - w * nm.dot(delta[i]);
                    a += w * w * nm.x * nm.x;
                    b += w * w * nm.x * nm.y;
                    c += w * w * nm.y * nm.y;
                    rhs += nm * (w * (r - other));
                }
                let det = a * c - b * b;
                if det.abs() < 1e-12 {
                    continue;
                }
                let new = Vec2::new((c * rhs.x - b * rhs.y) / det, (a * rhs.y - b * rhs.x) / det);
                let diff = new - delta[i];
                for &(k, w) in &by_pt[i] {
                    pred[k] += w * data[k].1.dot(diff);
                }
                delta[i] = new;
            }
        }
        for i in 0..n {
            let mut p = ch.pts[i] + delta[i];
            let off = p - start[i];
            if off.hypot() > max_move {
                p = start[i] + off * (max_move / off.hypot());
            }
            ch.pts[i] = p;
        }
        // Smooth joints stay smooth.
        for (&(a, b), &sm) in joints.iter().zip(&smooth) {
            if !sm {
                continue;
            }
            let (u, v) = ch.tangents(a, b);
            let (la, lb) = (ch.seg[a].len(), ch.seg[b].len());
            let j = ch.pts[ch.seg[b][0]];
            let dir = match (la > 2, lb > 2) {
                (true, true) => (u.normalize() + v.normalize()).normalize(),
                (false, true) => u.normalize(),
                (true, false) => v.normalize(),
                _ => continue,
            };
            if !dir.is_finite() {
                continue;
            }
            if la > 2 {
                let h = ch.seg[a][la - 2];
                let len = (j - ch.pts[h]).hypot();
                ch.pts[h] = j - dir * len;
            }
            if lb > 2 {
                let h = ch.seg[b][1];
                let len = (ch.pts[h] - j).hypot();
                ch.pts[h] = j + dir * len;
            }
        }
    }
    let out = ch.segs();
    let after = rms(project(&out, raw, closed).iter().map(|o| o.dist));
    let looped = out.iter().zip(segs).any(|(s, o)| match (s, o) {
        (PathSeg::Cubic(c), PathSeg::Cubic(c0)) => {
            backtrack(c) > 0.1 && backtrack(c) > backtrack(c0) + 1e-3
        }
        _ => false,
    });
    (after < before * 0.98 && !looped).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chain_moves_onto_its_samples() {
        // Samples on a bump, curve flat: ends fixed, the handles rise to the bump.
        let raw: Vec<Point> = (0..=60)
            .map(|i| {
                let x = i as f64 * 0.5;
                Point::new(x, 10.0 + 0.4 * (std::f64::consts::PI * x / 30.0).sin())
            })
            .collect();
        let flat = vec![PathSeg::Cubic(CubicBez::new(
            (0.0, 10.0),
            (10.0, 10.0),
            (20.0, 10.0),
            (30.0, 10.0),
        ))];
        let before = rms(project(&flat, &raw[1..60], false).iter().map(|o| o.dist));
        let out = refine_chain(&flat, &raw, false, 0.5, 4).expect("refined");
        let after = rms(project(&out, &raw[1..60], false).iter().map(|o| o.dist));
        assert!(after < before * 0.3, "{before} -> {after}");
        assert_eq!(out[0].start(), Point::new(0.0, 10.0));
        assert_eq!(out[0].end(), Point::new(30.0, 10.0));
    }

    #[test]
    fn rectangle_sides_follow_most_points() {
        // Upright box 40×20 whose top-left corner bulges out by 0.3: the box stays put.
        let mut p = Vec::new();
        for i in 0..80 {
            let x = 10.0 + i as f64 * 0.5;
            p.push(Point::new(x, if x < 12.0 { 19.7 } else { 20.0 }));
        }
        for i in 0..40 {
            p.push(Point::new(50.0, 20.0 + i as f64 * 0.5));
        }
        for i in 0..80 {
            p.push(Point::new(50.0 - i as f64 * 0.5, 40.0));
        }
        for i in 0..40 {
            p.push(Point::new(10.0, 40.0 - i as f64 * 0.5));
        }
        let Some(Prim::Rect { c, w, h, .. }) = crate::fit::rect_prim(&p, 1.0) else {
            panic!("no rectangle");
        };
        let top = c.y - h / 2.0;
        assert!((top - 20.0).abs() < 0.05, "top {top}");
        assert!((w - 40.0).abs() < 0.1 && (h - 20.0).abs() < 0.1, "{w}×{h}");
    }
}
