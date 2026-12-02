//! From lattice curves to smooth Bézier curves.
//!
//! For each shared curve:
//! 1. one sample per unit edge, at the edge midpoint moved across the edge by the coverage of
//!    blended pixels (sub-pixel position of anti-aliased boundaries);
//! 2. corners: turning angle over 2–3 samples above a threshold (local maxima only), the corner
//!    point snapped to the intersection of the tangent lines on both sides;
//! 3. Taubin smoothing between corners (more on aliased staircases than on blended edges);
//! 4. a C¹ Catmull–Rom spline through the samples, fitted by kurbo's optimal curve fitting
//!    (minimum number of cubics within the tolerance); nearly straight cubics become lines.

use crate::segment::{NO_PARTNER, Seg};
use crate::topo::{Curve, OUT, Topo};
use kurbo::simplify::SimplifyBezPath;
use kurbo::{BezPath, Line, ParamCurve, PathSeg, Point, Vec2};
use rayon::prelude::*;

#[derive(Clone, Debug)]
pub struct FitOpts {
    /// Fitting tolerance in pixels.
    pub tol: f64,
    /// Turning angle (radians) above which a sample is a corner.
    pub corner_angle: f64,
    /// Smoothing strength multiplier (1 = normal).
    pub smooth: f64,
}

fn edge_info(seg: &Seg, a: (i32, i32), b: (i32, i32)) -> (Point, Vec2, f64, bool) {
    let (x, y) = a;
    let (w, h) = (seg.w as i32, seg.h as i32);
    // (left pixel, right pixel, normal from left to right)
    let (pl, pr, n) = match (b.0 - a.0, b.1 - a.1) {
        (1, 0) => ((x, y - 1), (x, y), Vec2::new(0.0, 1.0)),
        (0, 1) => ((x, y), (x - 1, y), Vec2::new(-1.0, 0.0)),
        (-1, 0) => ((x - 1, y), (x - 1, y - 1), Vec2::new(0.0, -1.0)),
        _ => ((x - 1, y - 1), (x, y - 1), Vec2::new(1.0, 0.0)),
    };
    let mid = Point::new((a.0 + b.0) as f64 * 0.5, (a.1 + b.1) as f64 * 0.5);
    let inside = |p: (i32, i32)| p.0 >= 0 && p.1 >= 0 && p.0 < w && p.1 < h;
    if !inside(pl) || !inside(pr) {
        return (mid, n, 0.0, false);
    }
    let il = (pl.1 * w + pl.0) as usize;
    let ir = (pr.1 * w + pr.0) as usize;
    // A pixel one pixel thick (same colour on both sides across the edge normal) shares its
    // uncovered part between its two boundaries.
    let (nx, ny) = (n.x as i32, n.y as i32);
    let share = |p: (i32, i32), other: usize| -> f64 {
        let q = (
            p.0 + nx * (if p == pr { 1 } else { -1 }),
            p.1 + ny * (if p == pr { 1 } else { -1 }),
        );
        if inside(q) && seg.label[(q.1 * w + q.0) as usize] == seg.label[other] {
            0.5
        } else {
            1.0
        }
    };
    let mut off = 0.0;
    let mut mixed = false;
    if seg.partner[ir] != NO_PARTNER && seg.partner[ir] == seg.label[il] {
        off += (1.0 - seg.own[ir]) as f64 * share(pr, il);
        mixed = true;
    }
    if seg.partner[il] != NO_PARTNER && seg.partner[il] == seg.label[ir] {
        off -= (1.0 - seg.own[il]) as f64 * share(pl, ir);
        mixed = true;
    }
    (mid, n, off.clamp(-0.95, 0.95), mixed)
}

/// Turning angle at `i` measured with neighbours `k` samples away.
fn turn(p: &[Point], i: usize, k: usize, closed: bool) -> Option<f64> {
    let n = p.len();
    let (a, b) = if closed {
        ((i + n - k % n) % n, (i + k) % n)
    } else {
        if i < k || i + k >= n {
            return None;
        }
        (i - k, i + k)
    };
    let u = p[i] - p[a];
    let v = p[b] - p[i];
    if u.hypot2() < 1e-12 || v.hypot2() < 1e-12 {
        return None;
    }
    Some(u.cross(v).atan2(u.dot(v)).abs())
}

/// Least-squares line through points: (centroid, direction).
fn line_fit(p: &[Point]) -> Option<(Point, Vec2)> {
    if p.len() < 2 {
        return None;
    }
    let c = p.iter().fold(Vec2::ZERO, |s, q| s + q.to_vec2()) / p.len() as f64;
    let (mut sxx, mut sxy, mut syy) = (0.0, 0.0, 0.0);
    for q in p {
        let d = q.to_vec2() - c;
        sxx += d.x * d.x;
        sxy += d.x * d.y;
        syy += d.y * d.y;
    }
    let ang = 0.5 * (2.0 * sxy).atan2(sxx - syy);
    Some((c.to_point(), Vec2::new(ang.cos(), ang.sin())))
}

fn intersect(p: Point, d: Vec2, q: Point, e: Vec2) -> Option<Point> {
    let den = d.cross(e);
    if den.abs() < 0.2 {
        return None;
    }
    let t = (q - p).cross(e) / den;
    Some(p + d * t)
}

/// Samples, corner flags and whether the curve is mostly anti-aliased.
fn samples(c: &Curve, seg: &Seg, o: &FitOpts) -> (Vec<Point>, Vec<bool>, bool) {
    let n = c.pts.len();
    let border = c.left == OUT || c.right == OUT;
    let mut pts = Vec::with_capacity(n + 2);
    let mut mixed_count = 0;
    let edges = if c.closed { n } else { n - 1 };
    if !c.closed {
        pts.push(Point::new(c.pts[0].0 as f64, c.pts[0].1 as f64));
    }
    for k in 0..edges {
        let (a, b) = (c.pts[k], c.pts[(k + 1) % n]);
        let (m, nrm, off, mixed) = edge_info(seg, a, b);
        mixed_count += mixed as usize;
        pts.push(if border { m } else { m + nrm * off });
    }
    if !c.closed {
        pts.push(Point::new(c.pts[n - 1].0 as f64, c.pts[n - 1].1 as f64));
    }
    let aa = mixed_count * 3 >= edges.max(1);
    let m = pts.len();
    let mut corner = vec![false; m];
    if !c.closed {
        corner[0] = true;
        corner[m - 1] = true;
    }
    if m >= 5 {
        let score: Vec<f64> = (0..m)
            .map(|i| {
                let a = turn(&pts, i, 2, c.closed);
                let b = turn(&pts, i, 3, c.closed);
                match (a, b) {
                    (Some(a), Some(b)) => 0.5 * (a + b),
                    (Some(a), None) => a,
                    _ => 0.0,
                }
            })
            .collect();
        for i in 0..m {
            if score[i] < o.corner_angle {
                continue;
            }
            let is_max = (1..=2).all(|d| {
                let l = if c.closed {
                    (i + m - d) % m
                } else {
                    i.saturating_sub(d)
                };
                let r = if c.closed {
                    (i + d) % m
                } else {
                    (i + d).min(m - 1)
                };
                (l == i || score[i] >= score[l]) && (r == i || score[i] > score[r])
            });
            if is_max {
                corner[i] = true;
            }
        }
        // Snap corners to the intersection of the neighbouring tangent lines.
        let snapped: Vec<(usize, Point)> = (0..m)
            .filter(|&i| corner[i] && (c.closed || (i > 0 && i < m - 1)))
            .filter_map(|i| {
                let get = |j: isize| -> Option<Point> {
                    if c.closed {
                        Some(pts[(i as isize + j).rem_euclid(m as isize) as usize])
                    } else {
                        let k = i as isize + j;
                        (k >= 0 && (k as usize) < m).then(|| pts[k as usize])
                    }
                };
                let before: Vec<Point> = (1..=4).rev().filter_map(|j| get(-j)).collect();
                let after: Vec<Point> = (1..=4).filter_map(get).collect();
                let (p, d) = line_fit(&before)?;
                let (q, e) = line_fit(&after)?;
                let x = intersect(p, d, q, e)?;
                (x.distance(pts[i]) < 1.5).then_some((i, x))
            })
            .collect();
        for (i, x) in snapped {
            pts[i] = x;
        }
    }
    (pts, corner, aa)
}

/// Taubin (λ|μ) smoothing of the open run `p` with fixed end points.
fn taubin(p: &mut [Point], iters: usize) {
    if p.len() < 3 {
        return;
    }
    let mut tmp = p.to_vec();
    for _ in 0..iters {
        for f in [0.5, -0.53] {
            for i in 1..p.len() - 1 {
                let l = (p[i - 1].to_vec2() + p[i + 1].to_vec2()) * 0.5 - p[i].to_vec2();
                tmp[i] = p[i] + l * f;
            }
            let n = p.len();
            p[1..n - 1].copy_from_slice(&tmp[1..n - 1]);
        }
    }
}

fn snap_line(seg: PathSeg, tol: f64) -> PathSeg {
    if let PathSeg::Cubic(c) = seg {
        let ch = c.p3 - c.p0;
        let len = ch.hypot();
        if len < 1e-9 {
            return seg;
        }
        let dist = |p: Point| ((p - c.p0).cross(ch) / len).abs();
        let proj = |p: Point| (p - c.p0).dot(ch) / (len * len);
        let (t1, t2) = (proj(c.p1), proj(c.p2));
        if dist(c.p1) < tol * 0.3
            && dist(c.p2) < tol * 0.3
            && (-0.05..=1.05).contains(&t1)
            && (-0.05..=1.05).contains(&t2)
        {
            return PathSeg::Line(Line::new(c.p0, c.p3));
        }
    }
    seg
}

/// Fits one corner-free run of samples (end points kept exactly).
fn fit_run(p: &[Point], tol: f64, out: &mut Vec<PathSeg>) {
    // Coincident samples give zero-length spline pieces, which the fitter cannot handle.
    let mut q: Vec<Point> = Vec::with_capacity(p.len());
    for (i, &pt) in p.iter().enumerate() {
        if i + 1 == p.len() {
            while q.len() > 1 && q.last().is_some_and(|l| l.distance(pt) < 1e-3) {
                q.pop();
            }
            q.push(pt);
        } else if q.last().is_none_or(|l| l.distance(pt) >= 1e-3) {
            q.push(pt);
        }
    }
    let p = &q[..];
    let n = p.len();
    if n < 2 {
        return;
    }
    let (a, b) = (p[0], p[n - 1]);
    let ch = b - a;
    let len = ch.hypot();
    let straight = len > 1e-9
        && p.iter()
            .all(|q| ((*q - a).cross(ch) / len).abs() < tol * 0.5);
    if n == 2 || straight {
        out.push(PathSeg::Line(Line::new(a, b)));
        return;
    }
    let get = |i: isize| -> Point {
        if i < 0 {
            p[0] + (p[0] - p[1])
        } else if i as usize >= n {
            p[n - 1] + (p[n - 1] - p[n - 2])
        } else {
            p[i as usize]
        }
    };
    let mut path = BezPath::new();
    path.move_to(p[0]);
    for i in 0..n as isize - 1 {
        let (p0, p1, p2, p3) = (get(i - 1), get(i), get(i + 1), get(i + 2));
        let c1 = p1 + (p2 - p0) / 6.0;
        let c2 = p2 - (p3 - p1) / 6.0;
        path.curve_to(c1, c2, p2);
    }
    let src = SimplifyBezPath::new(&path);
    let fitted = kurbo::fit_to_bezpath(&src, tol);
    for s in fitted.segments() {
        out.push(snap_line(s, tol));
    }
}

/// Fits every curve of the topology; result `[i]` goes from the first to the last lattice
/// vertex of curve `i` (closed curves end where they start).
pub fn fit_all(topo: &Topo, seg: &Seg, o: &FitOpts) -> Vec<Vec<PathSeg>> {
    topo.curves
        .par_iter()
        .map(|c| {
            let (mut pts, corner, aa) = samples(c, seg, o);
            let iters = ((if aa { 1.0 } else { 4.0 }) * o.smooth).round() as usize;
            let border = c.left == OUT || c.right == OUT;
            let mut out = Vec::new();
            let m = pts.len();
            let mut idx: Vec<usize> = (0..m).filter(|&i| corner[i]).collect();
            if c.closed {
                if idx.is_empty() {
                    // No corner: start anywhere, close on the first sample.
                    pts.push(pts[0]);
                    if !border {
                        let last = pts.len() - 1;
                        taubin(&mut pts[..=last], iters);
                    }
                    fit_run(&pts, o.tol, &mut out);
                    return out;
                }
                // Rotate so the run starts and ends at the first corner.
                pts.rotate_left(idx[0]);
                pts.push(pts[0]);
                let shift = idx[0];
                idx = idx.iter().map(|&i| i - shift).collect();
                idx.push(pts.len() - 1);
                // A closed curve is a loop on its own, so its start point is free.
                let mut segs = Vec::new();
                for w in idx.windows(2) {
                    let run = &mut pts[w[0]..=w[1]];
                    if !border {
                        taubin(run, iters);
                    }
                    fit_run(run, o.tol, &mut segs);
                }
                return segs;
            }
            for w in idx.windows(2) {
                let run = &mut pts[w[0]..=w[1]];
                if !border {
                    taubin(run, iters);
                }
                fit_run(run, o.tol, &mut out);
            }
            out
        })
        .collect()
}

/// Evaluates the end point of a segment list (for checks).
pub fn end_point(s: &[PathSeg]) -> Option<Point> {
    s.last().map(|x| x.eval(1.0))
}

/// Appends a segment to a path.
pub fn push_seg(path: &mut BezPath, s: PathSeg) {
    match s {
        PathSeg::Line(l) => path.line_to(l.p1),
        PathSeg::Quad(q) => path.quad_to(q.p1, q.p2),
        PathSeg::Cubic(c) => path.curve_to(c.p1, c.p2, c.p3),
    }
}

/// Builds the path of one loop from fitted curves.
pub fn loop_path(path: &mut BezPath, parts: &[(u32, bool)], fitted: &[Vec<PathSeg>]) {
    let mut started = false;
    for &(ci, rev) in parts {
        let segs = &fitted[ci as usize];
        if rev {
            for s in segs.iter().rev() {
                let r = s.reverse();
                if !started {
                    path.move_to(r.start());
                    started = true;
                }
                push_seg(path, r);
            }
        } else {
            for s in segs {
                if !started {
                    path.move_to(s.start());
                    started = true;
                }
                push_seg(path, *s);
            }
        }
    }
    if started {
        path.close_path();
    }
}
