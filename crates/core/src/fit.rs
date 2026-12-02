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

use crate::doc::Prim;
use crate::segment::{NO_PARTNER, Seg};
use crate::topo::{Curve, OUT, Topo};
use crate::tune::tune;
use kurbo::simplify::SimplifyBezPath;
use kurbo::{BezPath, Line, ParamCurve, ParamCurveNearest, PathSeg, Point, Shape as _, Vec2};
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
pub(crate) fn line_fit(p: &[Point]) -> Option<(Point, Vec2)> {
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
pub(crate) fn samples(c: &Curve, seg: &Seg, o: &FitOpts) -> (Vec<Point>, Vec<bool>, bool) {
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
        // Anti-aliasing cuts a sharp corner at 45° over one sample, which lowers its score
        // (a right angle scores about 75°): a near-miss whose two sides are straight lines
        // takes the angle between those lines instead.
        let at = |i: isize| -> Option<Point> {
            if c.closed {
                Some(pts[i.rem_euclid(m as isize) as usize])
            } else {
                (i >= 0 && (i as usize) < m).then(|| pts[i as usize])
            }
        };
        let straight = |p: &[Point]| -> Option<(Point, Vec2)> {
            let (q, d) = line_fit(p)?;
            p.iter()
                .all(|&x| d.cross(x - q).abs() <= tune("fit.corner_line", 0.35))
                .then_some((q, d))
        };
        let score: Vec<f64> = (0..m)
            .map(|i| {
                let s = score[i];
                if s >= o.corner_angle || s < o.corner_angle - 20f64.to_radians() {
                    return s;
                }
                let i = i as isize;
                let before: Option<Vec<Point>> = (2..=6).rev().map(|j| at(i - j)).collect();
                let after: Option<Vec<Point>> = (2..=6).map(|j| at(i + j)).collect();
                let (Some(b), Some(a)) = (before, after) else {
                    return s;
                };
                match (straight(&b), straight(&a)) {
                    // The two lines must meet at the sample (not the two sides of a thin
                    // stroke's tip).
                    (Some((p, mut d)), Some((q, mut e)))
                        if intersect(p, d, q, e)
                            .is_some_and(|x| x.distance(pts[i as usize]) < 1.5) =>
                    {
                        // Orient both along the walk.
                        if d.dot(b[b.len() - 1] - b[0]) < 0.0 {
                            d = -d;
                        }
                        if e.dot(a[a.len() - 1] - a[0]) < 0.0 {
                            e = -e;
                        }
                        s.max(d.cross(e).atan2(d.dot(e)).abs())
                    }
                    _ => s,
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

/// A cubic whose control points lie within `0.3 × tol` of its chord, between its ends,
/// becomes a straight segment.
pub(crate) fn snap_line(seg: PathSeg, tol: f64) -> PathSeg {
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

/// Solves a 3×3 linear system by Cramer's rule.
fn solve3(m: [[f64; 3]; 3], v: [f64; 3]) -> Option<[f64; 3]> {
    let det = |a: [[f64; 3]; 3]| {
        a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1])
            - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
            + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0])
    };
    let d = det(m);
    if d.abs() < 1e-12 {
        return None;
    }
    Some(std::array::from_fn(|k| {
        let mut a = m;
        for r in 0..3 {
            a[r][k] = v[r];
        }
        det(a) / d
    }))
}

/// Circle through points: Kåsa algebraic fit, refined by Gauss–Newton on the geometric
/// distance (the algebraic fit alone is biased on short arcs).
pub(crate) fn fit_circle(p: &[Point]) -> Option<(Point, f64)> {
    if p.len() < 3 {
        return None;
    }
    let m = p.iter().fold(Vec2::ZERO, |s, q| s + q.to_vec2()) / p.len() as f64;
    let (mut a, mut b) = ([[0.0; 3]; 3], [0.0; 3]);
    for q in p {
        let (x, y) = (q.x - m.x, q.y - m.y);
        let row = [x, y, 1.0];
        let z = -(x * x + y * y);
        for i in 0..3 {
            for j in 0..3 {
                a[i][j] += row[i] * row[j];
            }
            b[i] += row[i] * z;
        }
    }
    let [d, e, f] = solve3(a, b)?;
    let (mut cx, mut cy) = (-d / 2.0, -e / 2.0);
    let mut r = (cx * cx + cy * cy - f).max(0.0).sqrt();
    for _ in 0..10 {
        let (mut jtj, mut jtr) = ([[0.0; 3]; 3], [0.0; 3]);
        for q in p {
            let (dx, dy) = (q.x - m.x - cx, q.y - m.y - cy);
            let di = dx.hypot(dy).max(1e-9);
            let jac = [-dx / di, -dy / di, -1.0];
            let res = di - r;
            for i in 0..3 {
                for j in 0..3 {
                    jtj[i][j] += jac[i] * jac[j];
                }
                jtr[i] -= jac[i] * res;
            }
        }
        let Some(step) = solve3(jtj, jtr) else { break };
        cx += step[0];
        cy += step[1];
        r += step[2];
        if step.iter().all(|s| s.abs() < 1e-7) {
            break;
        }
    }
    (r.is_finite() && r > 0.0).then(|| (Point::new(cx + m.x, cy + m.y), r))
}

/// Replaces an open corner-free run by a circular arc when the samples lie on one within
/// `tol`. End points are kept exactly (they are shared with the neighbouring runs).
fn arc_run(p: &[Point], tol: f64, out: &mut Vec<PathSeg>) -> bool {
    let n = p.len();
    if n < 6 {
        return false;
    }
    let Some((c, r)) = fit_circle(p) else {
        return false;
    };
    let (a, b) = (p[0], p[n - 1]);
    let chord = a.distance(b);
    if r > 20.0 * chord.max(1.0) || p.iter().any(|q| (q.distance(c) - r).abs() > tol * 0.5) {
        return false;
    }
    // Angular progress must be monotonic and cover a real arc.
    let mut sweep = 0.0;
    let mut sign = 0.0;
    for w in p.windows(2) {
        let (u, v) = (w[0] - c, w[1] - c);
        let da = u.cross(v).atan2(u.dot(v));
        if da.abs() < 1e-9 {
            continue;
        }
        if sign == 0.0 {
            sign = da.signum();
        } else if da.signum() != sign && da.abs() > 0.05 {
            return false;
        }
        sweep += da;
    }
    if !(0.35..6.0).contains(&sweep.abs()) {
        return false;
    }
    let ra = r.max(chord * 0.5 + 1e-9);
    let arc = kurbo::SvgArc {
        from: a,
        to: b,
        radii: Vec2::new(ra, ra),
        x_rotation: 0.0,
        large_arc: sweep.abs() > std::f64::consts::PI,
        sweep: sweep > 0.0,
    };
    let Some(arc) = kurbo::Arc::from_svg_arc(&arc) else {
        return false;
    };
    // Forcing the exact end points moves the centre: the final arc must still fit.
    if p.iter()
        .any(|q| (q.distance(arc.center) - ra).abs() > tol * 0.25)
    {
        return false;
    }
    let mut cur = a;
    arc.to_cubic_beziers(tol * 0.25, |p1, p2, p3| {
        out.push(PathSeg::Cubic(kurbo::CubicBez::new(cur, p1, p2, p3)));
        cur = p3;
    });
    if let Some(PathSeg::Cubic(last)) = out.last_mut() {
        last.p3 = b;
    }
    true
}

/// Real roots of x³ + a x² + b x + c.
fn cubic_roots(a: f64, b: f64, c: f64) -> Vec<f64> {
    let q = (a * a - 3.0 * b) / 9.0;
    let r = (2.0 * a * a * a - 9.0 * a * b + 27.0 * c) / 54.0;
    if r * r < q * q * q {
        let t = (r / (q * q * q).sqrt()).clamp(-1.0, 1.0).acos();
        let s = -2.0 * q.sqrt();
        (0..3)
            .map(|k| s * ((t + std::f64::consts::TAU * k as f64) / 3.0).cos() - a / 3.0)
            .collect()
    } else {
        let e = -(r.abs() + (r * r - q * q * q).sqrt()).cbrt() * r.signum();
        let f = if e.abs() > 1e-300 { q / e } else { 0.0 };
        vec![e + f - a / 3.0]
    }
}

/// Ellipse through points that may cover only part of it: direct least-squares fit
/// (Fitzgibbon, Pilu & Fisher 1999, in the numerically stable form of Halír & Flusser 1998),
/// on centred and scaled data. Axes brought within ±45° like [`closed_prim`].
pub(crate) fn fit_ellipse(p: &[Point]) -> Option<Prim> {
    if p.len() < 6 {
        return None;
    }
    let m = p.iter().fold(Vec2::ZERO, |s, q| s + q.to_vec2()) / p.len() as f64;
    let k = (p.iter().map(|q| (q.to_vec2() - m).hypot2()).sum::<f64>() / p.len() as f64).sqrt();
    if k < 1e-9 {
        return None;
    }
    let (mut s1, mut s2, mut s3) = ([[0.0; 3]; 3], [[0.0; 3]; 3], [[0.0; 3]; 3]);
    for q in p {
        let (x, y) = ((q.x - m.x) / k, (q.y - m.y) / k);
        let d1 = [x * x, x * y, y * y];
        let d2 = [x, y, 1.0];
        for i in 0..3 {
            for j in 0..3 {
                s1[i][j] += d1[i] * d1[j];
                s2[i][j] += d1[i] * d2[j];
                s3[i][j] += d2[i] * d2[j];
            }
        }
    }
    // T = -S3⁻¹ S2ᵀ, column by column.
    let mut t = [[0.0; 3]; 3];
    for col in 0..3 {
        let rhs = [-s2[col][0], -s2[col][1], -s2[col][2]];
        let x = solve3(s3, rhs)?;
        for row in 0..3 {
            t[row][col] = x[row];
        }
    }
    let mut mm = s1;
    for i in 0..3 {
        for j in 0..3 {
            mm[i][j] += (0..3).map(|l| s2[i][l] * t[l][j]).sum::<f64>();
        }
    }
    // C1⁻¹ M with C1 = [[0,0,2],[0,-1,0],[2,0,0]].
    let a = [
        [mm[2][0] / 2.0, mm[2][1] / 2.0, mm[2][2] / 2.0],
        [-mm[1][0], -mm[1][1], -mm[1][2]],
        [mm[0][0] / 2.0, mm[0][1] / 2.0, mm[0][2] / 2.0],
    ];
    let tr = a[0][0] + a[1][1] + a[2][2];
    let minors = a[0][0] * a[1][1] - a[0][1] * a[1][0] + a[0][0] * a[2][2] - a[0][2] * a[2][0]
        + a[1][1] * a[2][2]
        - a[1][2] * a[2][1];
    let det = a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1])
        - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
        + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0]);
    let mut conic = None;
    for lam in cubic_roots(-tr, minors, -det) {
        let rows: [[f64; 3]; 3] = std::array::from_fn(|i| {
            std::array::from_fn(|j| a[i][j] - if i == j { lam } else { 0.0 })
        });
        let cross = |u: [f64; 3], v: [f64; 3]| {
            [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ]
        };
        let cands = [
            cross(rows[0], rows[1]),
            cross(rows[0], rows[2]),
            cross(rows[1], rows[2]),
        ];
        let v = cands
            .into_iter()
            .max_by(|x, y| {
                let n = |z: &[f64; 3]| z.iter().map(|c| c * c).sum::<f64>();
                n(x).total_cmp(&n(y))
            })
            .unwrap_or([0.0; 3]);
        if 4.0 * v[0] * v[2] - v[1] * v[1] > 0.0 {
            conic = Some(v);
        }
    }
    let a1 = conic?;
    let a2: [f64; 3] = std::array::from_fn(|i| (0..3).map(|j| t[i][j] * a1[j]).sum());
    let (ca, cb, cc, cd, ce, cf) = (a1[0], a1[1], a1[2], a2[0], a2[1], a2[2]);
    let den = cb * cb - 4.0 * ca * cc;
    if den >= 0.0 {
        return None;
    }
    let x0 = (2.0 * cc * cd - cb * ce) / den;
    let y0 = (2.0 * ca * ce - cb * cd) / den;
    let f0 = ca * x0 * x0 + cb * x0 * y0 + cc * y0 * y0 + cd * x0 + ce * y0 + cf;
    // Quadratic form [[A, B/2], [B/2, C]]: eigenvalues and the direction of the smaller one.
    let (h, d) = (
        (ca + cc) / 2.0,
        (((ca - cc) / 2.0).powi(2) + cb * cb / 4.0).sqrt(),
    );
    let (l1, l2) = (h - d, h + d);
    if (l1 * f0 >= 0.0) || (l2 * f0 >= 0.0) {
        return None;
    }
    let (rx, ry) = ((-f0 / l1).sqrt() * k, (-f0 / l2).sqrt() * k);
    // Eigenvector of l1 (major axis).
    let mut rot = if cb.abs() > 1e-12 {
        (l1 - ca).atan2(cb / 2.0)
    } else if ca <= cc {
        0.0
    } else {
        std::f64::consts::FRAC_PI_2
    };
    let (mut rx, mut ry) = (rx, ry);
    rot = (rot + std::f64::consts::FRAC_PI_2).rem_euclid(std::f64::consts::PI)
        - std::f64::consts::FRAC_PI_2;
    if rot.abs() > std::f64::consts::FRAC_PI_4 {
        std::mem::swap(&mut rx, &mut ry);
        rot -= std::f64::consts::FRAC_PI_2.copysign(rot);
    }
    let c = Point::new(x0 * k + m.x, y0 * k + m.y);
    (rx.is_finite() && ry.is_finite()).then_some(Prim::Ellipse { c, rx, ry, rot })
}

/// Ellipse with the same area moments as the polygon `p`, kept if every sample lies within
/// `tol` of it; nearly round ones become circles.
pub(crate) fn closed_prim(p: &[Point], tol: f64) -> Option<Prim> {
    let n = p.len();
    if n < 8 {
        return None;
    }
    // Green's theorem: area, centroid and second moments of the polygon.
    let (mut a2, mut sx, mut sy, mut sxx, mut sxy, mut syy) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    for i in 0..n {
        let (q0, q1) = (p[i], p[(i + 1) % n]);
        let cr = q0.x * q1.y - q1.x * q0.y;
        a2 += cr;
        sx += (q0.x + q1.x) * cr;
        sy += (q0.y + q1.y) * cr;
        sxx += (q0.x * q0.x + q0.x * q1.x + q1.x * q1.x) * cr;
        syy += (q0.y * q0.y + q0.y * q1.y + q1.y * q1.y) * cr;
        sxy += (q0.x * q1.y + 2.0 * q0.x * q0.y + 2.0 * q1.x * q1.y + q1.x * q0.y) * cr;
    }
    let area = a2 / 2.0;
    if area.abs() < 4.0 {
        return None;
    }
    let (cx, cy) = (sx / (6.0 * area), sy / (6.0 * area));
    let cxx = sxx / (12.0 * area) - cx * cx;
    let cyy = syy / (12.0 * area) - cy * cy;
    let cxy = sxy / (24.0 * area) - cx * cy;
    // Eigen-decomposition of the 2×2 covariance; a uniform ellipse has variance (axis/2)².
    let tr = cxx + cyy;
    let disc = ((cxx - cyy) * (cxx - cyy) / 4.0 + cxy * cxy).sqrt();
    let (l1, l2) = (tr / 2.0 + disc, tr / 2.0 - disc);
    if l2 <= 0.0 {
        return None;
    }
    let (rx, ry) = (2.0 * l1.sqrt(), 2.0 * l2.sqrt());
    if rx - ry < tol {
        let (c, r) = fit_circle(p)?;
        return p
            .iter()
            .all(|q| (q.distance(c) - r).abs() <= tol * 0.5)
            .then_some(Prim::Circle { c, r });
    }
    // Major axis direction, brought within ±45° by swapping the axes.
    let mut rot = 0.5 * (2.0 * cxy).atan2(cxx - cyy);
    let (mut rx, mut ry) = (rx, ry);
    if rot.abs() > std::f64::consts::FRAC_PI_4 {
        std::mem::swap(&mut rx, &mut ry);
        rot -= std::f64::consts::FRAC_PI_2.copysign(rot);
    }
    let c = Point::new(cx, cy);
    let fits = |rot: f64| {
        let (cs, sn) = (rot.cos(), rot.sin());
        p.iter().all(|q| {
            let d = *q - c;
            let (u, v) = (d.x * cs + d.y * sn, -d.x * sn + d.y * cs);
            let k = ((u / rx).powi(2) + (v / ry).powi(2)).sqrt();
            k > 1e-9 && (u.hypot(v) * (1.0 - 1.0 / k)).abs() <= tol * 0.5
        })
    };
    // Simplest model first: upright when that also fits.
    if rot.abs() < 2f64.to_radians() && fits(0.0) {
        rot = 0.0;
    } else if !fits(rot) {
        return None;
    }
    Some(Prim::Ellipse { c, rx, ry, rot })
}

/// Path segments of a primitive, starting and ending at its first point.
pub(crate) fn prim_segs(pr: Prim, tol: f64) -> Vec<PathSeg> {
    let path = match pr {
        Prim::Circle { c, r } => kurbo::Circle::new(c, r).to_path(tol * 0.25),
        Prim::Ellipse { c, rx, ry, rot } => {
            kurbo::Ellipse::new(c, Vec2::new(rx, ry), rot).to_path(tol * 0.25)
        }
        Prim::Rect { c, w, h, rot, r } => {
            let rr = kurbo::RoundedRect::new(-w / 2.0, -h / 2.0, w / 2.0, h / 2.0, r);
            let mut p = rr.to_path(tol * 0.25);
            p.apply_affine(kurbo::Affine::translate(c.to_vec2()) * kurbo::Affine::rotate(rot));
            p
        }
    };
    path.segments().collect()
}

/// Distance a cubic travels backwards along its chord (0 for a curve that only moves
/// forward); a fitted cubic doubling back on itself shows a small loop.
pub(crate) fn backtrack(c: &kurbo::CubicBez) -> f64 {
    let ch = c.p3 - c.p0;
    let len = ch.hypot();
    if len < 1e-9 {
        return 0.0;
    }
    let u = ch / len;
    let mut back = 0.0;
    let mut last = 0.0;
    for k in 1..=32 {
        let x = (c.eval(k as f64 / 32.0) - c.p0).dot(u);
        if x < last {
            back += last - x;
        }
        last = x;
    }
    back
}

/// Appends the segments of `fitted`, a fit of the polyline `p` (same end points), to `out`:
/// nearly straight cubics become lines, and a cubic that doubles back on itself is repaired.
///
/// The fitter matches the samples to the curve, not the curve to the samples: on nearly
/// straight samples a cubic may overshoot and come back along the line, a loop that a fill
/// hides but an outline or a cutter follows.
pub(crate) fn checked(fitted: &BezPath, p: &[Point], tol: f64, out: &mut Vec<PathSeg>) {
    let mut from = 0;
    for s in fitted.segments() {
        let to = span_end(p, from, s.end());
        match s {
            PathSeg::Cubic(c) if backtrack(&c) > 0.1 => {
                let span: Vec<Point> = std::iter::once(c.p0)
                    .chain(p[from + 1..=to].iter().copied())
                    .chain(std::iter::once(c.p3))
                    .collect();
                repair(c, &span, tol, out);
            }
            _ => out.push(snap_line(s, tol)),
        }
        from = to;
    }
}

/// Index of the last sample at or before `end` on the polyline `p`, searching from `from`:
/// the start of the polyline piece nearest to `end`.
fn span_end(p: &[Point], from: usize, end: Point) -> usize {
    let mut best = (f64::INFINITY, from);
    for i in from..p.len().saturating_sub(1) {
        let d = Line::new(p[i], p[i + 1]).nearest(end, 1e-6).distance_sq;
        if d < best.0 - 1e-12 {
            best = (d, i);
        }
    }
    best.1
}

/// Largest distance from points along `c` to the polyline `span`, and from the points of
/// `span` to `c`.
fn deviation(c: &kurbo::CubicBez, span: &[Point]) -> f64 {
    let to_poly = |q: Point| {
        span.windows(2)
            .map(|w| Line::new(w[0], w[1]).nearest(q, 1e-6).distance_sq)
            .fold(f64::INFINITY, f64::min)
    };
    let a = (0..=32)
        .map(|k| to_poly(c.eval(k as f64 / 32.0)))
        .fold(0.0, f64::max);
    let b = span
        .iter()
        .map(|&q| c.nearest(q, 1e-6).distance_sq)
        .fold(0.0, f64::max);
    a.max(b).sqrt()
}

/// Replaces a cubic that doubles back on itself, fitted to the samples `span` (its end
/// points first and last): by the same cubic with handles shortened to a third of the chord
/// if that follows the samples within `tol`, else by straight segments through the samples
/// (Douglas–Peucker within half the tolerance).
fn repair(c: kurbo::CubicBez, span: &[Point], tol: f64, out: &mut Vec<PathSeg>) {
    let short = short_handles(c);
    if deviation(&short, span) <= tol {
        out.push(snap_line(PathSeg::Cubic(short), tol));
        return;
    }
    let mut keep = vec![false; span.len()];
    keep[0] = true;
    keep[span.len() - 1] = true;
    let mut stack = vec![(0, span.len() - 1)];
    while let Some((a, b)) = stack.pop() {
        let line = Line::new(span[a], span[b]);
        let far = (a + 1..b)
            .map(|i| (line.nearest(span[i], 1e-6).distance_sq, i))
            .fold((0.0, a), |m, x| if x.0 > m.0 { x } else { m });
        if far.0.sqrt() > tol * 0.5 {
            keep[far.1] = true;
            stack.push((a, far.1));
            stack.push((far.1, b));
        }
    }
    let pts: Vec<Point> = (0..span.len())
        .filter(|&i| keep[i])
        .map(|i| span[i])
        .collect();
    for w in pts.windows(2) {
        out.push(PathSeg::Line(Line::new(w[0], w[1])));
    }
}

/// The same cubic with handles pointing forward and no longer than a third of the chord.
fn short_handles(c: kurbo::CubicBez) -> kurbo::CubicBez {
    let ch = c.p3 - c.p0;
    let len = ch.hypot();
    let handle = |h: Vec2| -> Vec2 {
        let l = h.hypot();
        if l < 1e-9 || h.dot(ch) <= 0.0 {
            ch / 3.0
        } else {
            h * ((len / 3.0).min(l) / l)
        }
    };
    kurbo::CubicBez::new(
        c.p0,
        c.p0 + handle(c.p1 - c.p0),
        c.p3 - handle(c.p3 - c.p2),
        c.p3,
    )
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
    if a.distance(b) > 1e-6 && arc_run(p, tol, out) {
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
    checked(&fitted, p, tol, out);
}

/// Fitted curves: `segs[i]` goes from the first to the last lattice vertex of curve `i`
/// (closed curves end where they start); `prims[i]` is set when closed curve `i` is a
/// circle or an ellipse.
pub struct Fitted {
    pub segs: Vec<Vec<PathSeg>>,
    pub prims: Vec<Option<Prim>>,
}

/// Fits every curve of the topology.
pub fn fit_all(topo: &Topo, seg: &Seg, o: &FitOpts) -> Fitted {
    let (segs, prims) = topo.curves.par_iter().map(|c| fit_curve(c, seg, o)).unzip();
    Fitted { segs, prims }
}

fn fit_curve(c: &Curve, seg: &Seg, o: &FitOpts) -> (Vec<PathSeg>, Option<Prim>) {
    let (mut pts, corner, aa) = samples(c, seg, o);
    let iters = ((if aa {
        tune("fit.taubin_aa", 1.0)
    } else {
        tune("fit.taubin_alias", 4.0)
    }) * o.smooth)
        .round() as usize;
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
                let pr =
                    closed_prim(&pts[..last], o.tol).or_else(|| rect_prim(&pts[..last], o.tol));
                if let Some(pr) = pr {
                    return (prim_segs(pr, o.tol), Some(pr));
                }
            }
            fit_run(&pts, o.tol, &mut out);
            return (out, None);
        }
        // Rotate so the run starts and ends at the first corner.
        pts.rotate_left(idx[0]);
        pts.push(pts[0]);
        let shift = idx[0];
        idx = idx.iter().map(|&i| i - shift).collect();
        idx.push(pts.len() - 1);
    }
    if !border {
        for w in idx.windows(2) {
            taubin(&mut pts[w[0]..=w[1]], iters);
        }
        if c.closed
            && let Some(pr) = rect_prim(&pts[..pts.len() - 1], o.tol)
        {
            return (prim_segs(pr, o.tol), Some(pr));
        }
    }
    for w in idx.windows(2) {
        fit_run(&pts[w[0]..=w[1]], o.tol, &mut out);
    }
    (out, None)
}

/// Rectangle, possibly rotated and with rounded corners, through the closed polygon `p`
/// within `tol`. Orientation: length-weighted circular mean of the edge directions modulo
/// 90°; size: bounding box in that frame; corner radius: best fit of the rounded-box
/// distance function.
pub(crate) fn rect_prim(p: &[Point], tol: f64) -> Option<Prim> {
    let n = p.len();
    if n < 8 {
        return None;
    }
    let (mut sc, mut ss) = (0.0, 0.0);
    for i in 0..n {
        let d = p[(i + 1) % n] - p[i];
        let l = d.hypot();
        if l > 1e-9 {
            let a = 4.0 * d.y.atan2(d.x);
            sc += l * a.cos();
            ss += l * a.sin();
        }
    }
    let rot = ss.atan2(sc) / 4.0;
    // Simplest model first: upright when that also fits.
    if rot.abs() < 2f64.to_radians()
        && let Some(r) = rect_at(p, 0.0, tol)
    {
        return Some(r);
    }
    rect_at(p, rot, tol)
}

pub(crate) fn rect_at(p: &[Point], rot: f64, tol: f64) -> Option<Prim> {
    let (cs, sn) = (rot.cos(), rot.sin());
    let local: Vec<(f64, f64)> = p
        .iter()
        .map(|q| (q.x * cs + q.y * sn, -q.x * sn + q.y * cs))
        .collect();
    let (mut x0, mut x1, mut y0, mut y1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for &(x, y) in &local {
        x0 = x0.min(x);
        x1 = x1.max(x);
        y0 = y0.min(y);
        y1 = y1.max(y);
    }
    let (hw, hh) = ((x1 - x0) / 2.0, (y1 - y0) / 2.0);
    if hw < 2.0 || hh < 2.0 {
        return None;
    }
    let (mx, my) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    let err = |r: f64| -> f64 {
        local
            .iter()
            .map(|&(x, y)| {
                let (qx, qy) = ((x - mx).abs() - hw + r, (y - my).abs() - hh + r);
                (qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r).abs()
            })
            .fold(0.0, f64::max)
    };
    let rmax = hw.min(hh);
    let steps = 64;
    let mut best = (f64::MAX, 0.0);
    for k in 0..=steps {
        let r = rmax * k as f64 / steps as f64;
        let e = err(r);
        if e < best.0 {
            best = (e, r);
        }
    }
    let span = rmax / steps as f64;
    for k in -16..=16 {
        let r = (best.1 + span * k as f64 / 16.0).clamp(0.0, rmax);
        let e = err(r);
        if e < best.0 {
            best = (e, r);
        }
    }
    if best.0 > tol * 0.5 {
        return None;
    }
    // Sharp corners when they fit too (aliasing rounds them slightly).
    let r = if err(0.0) <= tol * 0.5 { 0.0 } else { best.1 };
    // A squarish box rounded almost to a circle is a circle the circle test missed (noise):
    // leave it to the free-form fit rather than calling it a rectangle. Pills stay.
    if r > 0.6 * rmax && hw.max(hh) < 1.5 * rmax {
        return None;
    }
    let pr = Prim::Rect {
        c: Point::new(mx * cs - my * sn, mx * sn + my * cs),
        w: 2.0 * hw,
        h: 2.0 * hh,
        rot,
        r,
    };
    // The box above reaches the outermost points (a corner that bulges, a stair step):
    // least squares over all of them puts the sides where most points are.
    Some(crate::refine::refine_prim(pr, p, tol, 3).unwrap_or(pr))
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
    loop_path_with(path, parts, |ci| {
        (std::borrow::Cow::Borrowed(&fitted[ci as usize][..]), false)
    });
}

fn set_start(s: &mut PathSeg, p: Point) {
    match s {
        PathSeg::Line(l) => l.p0 = p,
        PathSeg::Quad(q) => q.p0 = p,
        PathSeg::Cubic(c) => c.p0 = p,
    }
}

fn set_end(s: &mut PathSeg, p: Point) {
    match s {
        PathSeg::Line(l) => l.p1 = p,
        PathSeg::Quad(q) => q.p2 = p,
        PathSeg::Cubic(c) => c.p3 = p,
    }
}

/// Segments moved by `d` along their right-hand normal (the side of [`Curve::right`] when
/// `d > 0`). Control points move with the normal at their end (Tiller–Hanson), which is
/// close enough for the half-pixel shifts used here; segments still meet (average shift).
pub fn offset_segs(segs: &[PathSeg], d: f64) -> Vec<PathSeg> {
    let normal = |v: Vec2| {
        let l = v.hypot();
        if l < 1e-12 {
            Vec2::ZERO
        } else {
            Vec2::new(-v.y, v.x) * (d / l)
        }
    };
    let tan = |a: Point, b: Point, c: Point| if a.distance(b) > 1e-9 { b - a } else { c - a };
    let mut out: Vec<PathSeg> = segs
        .iter()
        .map(|s| match *s {
            PathSeg::Line(l) => {
                let n = normal(l.p1 - l.p0);
                PathSeg::Line(kurbo::Line::new(l.p0 + n, l.p1 + n))
            }
            PathSeg::Quad(q) => {
                let (n0, n1) = (normal(q.p1 - q.p0), normal(q.p2 - q.p1));
                let nm = normal(q.p2 - q.p0);
                PathSeg::Quad(kurbo::QuadBez::new(q.p0 + n0, q.p1 + nm, q.p2 + n1))
            }
            PathSeg::Cubic(c) => {
                let n0 = normal(tan(c.p0, c.p1, c.p2));
                let n1 = normal(-tan(c.p3, c.p2, c.p1));
                PathSeg::Cubic(kurbo::CubicBez::new(
                    c.p0 + n0,
                    c.p1 + n0,
                    c.p2 + n1,
                    c.p3 + n1,
                ))
            }
        })
        .collect();
    for k in 1..out.len() {
        let j = out[k - 1].end().midpoint(out[k].start());
        set_end(&mut out[k - 1], j);
        set_start(&mut out[k], j);
    }
    // Moving the ends of a very short cubic can turn it back on itself.
    for s in &mut out {
        if let PathSeg::Cubic(c) = *s
            && backtrack(&c) > 0.1
        {
            let short = short_handles(c);
            *s = if backtrack(&short) > 0.1 {
                PathSeg::Line(Line::new(c.p0, c.p3))
            } else {
                PathSeg::Cubic(short)
            };
        }
    }
    out
}

/// [`loop_path`] with the segments of each curve given by `seg_of`, with whether they were
/// shifted ([`offset_segs`]). Where a shifted curve meets one that is not, both keep the
/// original junction point (the shift tapers off there).
pub fn loop_path_with<'a>(
    path: &mut BezPath,
    parts: &[(u32, bool)],
    seg_of: impl Fn(u32) -> (std::borrow::Cow<'a, [PathSeg]>, bool),
) {
    let mut runs: Vec<(Vec<PathSeg>, bool)> = parts
        .iter()
        .map(|&(ci, rev)| {
            let (segs, shifted) = seg_of(ci);
            let v: Vec<PathSeg> = if rev {
                segs.iter().rev().map(|s| s.reverse()).collect()
            } else {
                segs.to_vec()
            };
            (v, shifted)
        })
        .filter(|r| !r.0.is_empty())
        .collect();
    let n = runs.len();
    if n == 0 {
        return;
    }
    if runs.iter().any(|r| r.1) {
        for i in 0..n {
            let k = (i + 1) % n;
            let (end, start) = (runs[i].0.last().unwrap().end(), runs[k].0[0].start());
            let j = match (runs[i].1, runs[k].1) {
                (true, true) => end.midpoint(start),
                (true, false) => start,
                _ => end,
            };
            set_end(runs[i].0.last_mut().unwrap(), j);
            set_start(&mut runs[k].0[0], j);
        }
    }
    path.move_to(runs[0].0[0].start());
    for (segs, _) in &runs {
        for s in segs {
            push_seg(path, *s);
        }
    }
    path.close_path();
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::ParamCurveArclen;

    /// A short zigzag of samples (photo_synth with a slightly finer palette) on which kurbo's
    /// curve fitting never returned (`vendor/kurbo`, patched `solve_itp_fallible`).
    #[test]
    fn short_zigzag_fit_terminates() {
        let p = [
            Point::new(172.5, 233.0),
            Point::new(173.06659816764295, 232.5),
            Point::new(172.40782031595708, 232.0),
            Point::new(171.55763098172844, 231.5),
            Point::new(172.0, 231.0),
        ];
        let mut out = Vec::new();
        fit_run(&p, 0.5477225575051662, &mut out);
        assert!(!out.is_empty());
    }

    fn ring(c: Point, rx: f64, ry: f64, rot: f64, n: usize, noise: f64) -> Vec<Point> {
        (0..n)
            .map(|i| {
                let t = i as f64 / n as f64 * std::f64::consts::TAU;
                // Deterministic ±noise wobble, like aliased edge samples.
                let e = noise * if i % 2 == 0 { 1.0 } else { -1.0 };
                let (x, y) = ((rx + e) * t.cos(), (ry + e) * t.sin());
                Point::new(
                    c.x + x * rot.cos() - y * rot.sin(),
                    c.y + x * rot.sin() + y * rot.cos(),
                )
            })
            .collect()
    }

    #[test]
    fn circle_and_ellipse_are_recognised() {
        let c = Point::new(40.0, 30.0);
        let p = ring(c, 20.0, 20.0, 0.0, 120, 0.05);
        match closed_prim(&p, 0.5) {
            Some(Prim::Circle { c: k, r }) => {
                assert!(k.distance(c) < 0.05 && (r - 20.0).abs() < 0.05, "{k:?} {r}")
            }
            other => panic!("{other:?}"),
        }
        let p = ring(c, 30.0, 12.0, 0.4, 160, 0.05);
        match closed_prim(&p, 0.5) {
            Some(Prim::Ellipse { rx, ry, rot, .. }) => {
                assert!(
                    (rx - 30.0).abs() < 0.2 && (ry - 12.0).abs() < 0.2,
                    "{rx} {ry}"
                );
                assert!((rot - 0.4).abs() < 0.01, "{rot}");
            }
            other => panic!("{other:?}"),
        }
        // A rounded square is neither.
        let sq: Vec<Point> = (0..80)
            .map(|i| {
                let t = i as f64 / 80.0 * std::f64::consts::TAU;
                let (x, y) = (t.cos(), t.sin());
                let k = (x.abs().powi(6) + y.abs().powi(6)).powf(1.0 / 6.0);
                Point::new(20.0 * x / k, 20.0 * y / k)
            })
            .collect();
        assert_eq!(closed_prim(&sq, 0.5), None);
    }

    /// Samples along a rounded rectangle outline (centre, size, turn, radius), ~1 px apart.
    fn rounded(c: Point, w: f64, h: f64, rot: f64, r: f64) -> Vec<Point> {
        let mut path =
            kurbo::RoundedRect::new(-w / 2.0, -h / 2.0, w / 2.0, h / 2.0, r).to_path(0.01);
        path.apply_affine(kurbo::Affine::translate(c.to_vec2()) * kurbo::Affine::rotate(rot));
        let mut out = Vec::new();
        for s in path.segments() {
            let n = (s.arclen(0.01) as usize).max(1);
            for k in 0..n {
                out.push(s.eval(k as f64 / n as f64));
            }
        }
        out
    }

    #[test]
    fn rectangles_are_recognised_simplest_first() {
        let c = Point::new(60.0, 40.0);
        // Nearly upright, sharp: snapped to upright, no radius.
        match rect_prim(&rounded(c, 50.0, 30.0, 0.004, 0.0), 0.5) {
            Some(Prim::Rect { w, h, rot, r, .. }) => {
                assert!(
                    (w - 50.0).abs() < 0.25 && (h - 30.0).abs() < 0.25,
                    "{w} {h}"
                );
                assert_eq!((rot, r), (0.0, 0.0));
            }
            other => panic!("{other:?}"),
        }
        // Turned and rounded.
        match rect_prim(&rounded(c, 50.0, 30.0, 0.5, 6.0), 0.5) {
            Some(Prim::Rect { rot, r, .. }) => {
                assert!(
                    (rot - 0.5).abs() < 0.01 && (r - 6.0).abs() < 0.3,
                    "{rot} {r}"
                );
            }
            other => panic!("{other:?}"),
        }
        // A square rounded almost into a circle is left alone; a pill is kept.
        assert_eq!(rect_prim(&rounded(c, 30.0, 30.0, 0.0, 14.0), 0.5), None);
        assert!(rect_prim(&rounded(c, 60.0, 20.0, 0.0, 10.0), 0.5).is_some());
    }

    #[test]
    fn ellipse_from_a_third_of_its_outline() {
        let c = Point::new(200.0, 120.0);
        let all = ring(c, 60.0, 25.0, 0.6, 300, 0.0);
        let part = &all[..100];
        match fit_ellipse(part) {
            Some(Prim::Ellipse { c: k, rx, ry, rot }) => {
                assert!(k.distance(c) < 0.01, "{k:?}");
                assert!(
                    (rx - 60.0).abs() < 0.01 && (ry - 25.0).abs() < 0.01,
                    "{rx} {ry}"
                );
                assert!((rot - 0.6).abs() < 1e-4, "{rot}");
            }
            other => panic!("{other:?}"),
        }
        // Major axis vertical: axes swapped, upright.
        match fit_ellipse(&ring(c, 20.0, 40.0, 0.0, 200, 0.0)[..90]) {
            Some(Prim::Ellipse { rx, ry, rot, .. }) => {
                assert!((rx - 20.0).abs() < 0.01 && (ry - 40.0).abs() < 0.01 && rot.abs() < 1e-6);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn arc_keeps_end_points_and_radius() {
        let c = Point::new(0.0, 0.0);
        let p: Vec<Point> = (0..=30)
            .map(|i| {
                let t = i as f64 / 30.0 * 2.0;
                Point::new(50.0 * t.cos(), 50.0 * t.sin())
            })
            .collect();
        let mut out = Vec::new();
        assert!(arc_run(&p, 0.5, &mut out));
        assert_eq!(out.first().unwrap().start(), p[0]);
        assert_eq!(out.last().unwrap().end(), p[30]);
        for s in &out {
            for k in 0..=10 {
                let d = s.eval(k as f64 / 10.0).distance(c);
                assert!((d - 50.0).abs() < 0.05, "{d}");
            }
        }
        // A wavy run is not an arc.
        let w: Vec<Point> = (0..30)
            .map(|i| Point::new(i as f64, 3.0 * (i as f64 * 0.5).sin()))
            .collect();
        assert!(!arc_run(&w, 0.5, &mut Vec::new()));
    }
}
