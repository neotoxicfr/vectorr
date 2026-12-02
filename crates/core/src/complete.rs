//! Shapes that are a simple figure (circle, ellipse, rectangle) although their outline is split
//! between several neighbours, possibly with a part hidden under one of them.
//!
//! Used in stacked mode, where a shape drawn later covers the ones below:
//! - a region whose whole outline fits a figure is that figure;
//! - a region whose outline fits a figure except where a neighbour F (or two) bites into it is
//!   drawn as the whole figure, under F. Accepted only when the visible outline fits within
//!   tolerance and covers at least half of the figure, the shared boundary really lies inside
//!   the figure (the shared boundary belongs to the front shape: that tells which one is in
//!   front), and every pixel of the completed part belongs to F (or to what sits in the
//!   region's holes), so that F hides it.

use crate::doc::Prim;
use crate::fit::{closed_prim, fit_circle, fit_ellipse, rect_at, rect_prim};
use crate::topo::{OUT, Topo};
use kurbo::{ParamCurve, PathSeg, Point, Vec2};
use rayon::prelude::*;

/// What region `r` becomes: `prim` (minus `cut` when set), drawn below the regions in
/// `fronts`.
#[derive(Clone, Debug)]
pub struct Completion {
    pub prim: Prim,
    pub fronts: Vec<u32>,
    pub cut: Option<Prim>,
}

/// Rough length of a segment (mean of chord and control polygon).
fn seg_len(s: &PathSeg) -> f64 {
    match *s {
        PathSeg::Line(l) => l.p0.distance(l.p1),
        PathSeg::Quad(q) => 0.5 * (q.p0.distance(q.p2) + q.p0.distance(q.p1) + q.p1.distance(q.p2)),
        PathSeg::Cubic(c) => {
            0.5 * (c.p0.distance(c.p3)
                + c.p0.distance(c.p1)
                + c.p1.distance(c.p2)
                + c.p2.distance(c.p3))
        }
    }
}

/// Points along a fitted curve, about one per pixel, first to last.
pub(crate) fn curve_points(segs: &[PathSeg]) -> Vec<Point> {
    let mut out = Vec::new();
    for s in segs {
        let n = (seg_len(s).ceil() as usize).clamp(1, 4096);
        for k in 0..n {
            out.push(s.eval(k as f64 / n as f64));
        }
    }
    if let Some(s) = segs.last() {
        out.push(s.end());
    }
    out
}

/// Direction leaving the start of a segment, and arriving at its end.
fn tangents(s: &PathSeg) -> (Vec2, Vec2) {
    let first = |v: &[Vec2]| {
        v.iter()
            .copied()
            .find(|d| d.hypot2() > 1e-12)
            .unwrap_or_default()
    };
    match *s {
        PathSeg::Line(l) => (l.p1 - l.p0, l.p1 - l.p0),
        PathSeg::Quad(q) => (
            first(&[q.p1 - q.p0, q.p2 - q.p0]),
            first(&[q.p2 - q.p1, q.p2 - q.p0]),
        ),
        PathSeg::Cubic(c) => (
            first(&[c.p1 - c.p0, c.p2 - c.p0, c.p3 - c.p0]),
            first(&[c.p3 - c.p2, c.p3 - c.p1, c.p3 - c.p0]),
        ),
    }
}

/// A closed curve cut at its corners (turns sharper than 25°): one run of points between
/// consecutive corners. Empty with fewer than two corners.
fn corner_runs(segs: &[PathSeg]) -> Vec<Vec<Point>> {
    let n = segs.len();
    let corners: Vec<usize> = (0..n)
        .filter(|&i| {
            let a = tangents(&segs[(i + n - 1) % n]).1;
            let b = tangents(&segs[i]).0;
            a.cross(b).atan2(a.dot(b)).abs() > 25f64.to_radians()
        })
        .collect();
    if corners.len() < 2 {
        return Vec::new();
    }
    (0..corners.len())
        .map(|k| {
            let (a, b) = (corners[k], corners[(k + 1) % corners.len()]);
            let run: Vec<PathSeg> = (0..(b + n - a - 1) % n + 1)
                .map(|j| segs[(a + j) % n])
                .collect();
            curve_points(&run)
        })
        .collect()
}

fn run_len(p: &[Point]) -> f64 {
    p.windows(2).map(|w| w[0].distance(w[1])).sum()
}

/// Rectangle through visible runs: orientation from the edges inside each run only (gaps
/// between runs are not edges), upright first when that fits.
fn rect_of_runs(runs: &[&[Point]], tol: f64) -> Option<Prim> {
    let (mut sc, mut ss) = (0.0, 0.0);
    for run in runs {
        for w in run.windows(2) {
            let d = w[1] - w[0];
            let l = d.hypot();
            if l > 1e-9 {
                let a = 4.0 * d.y.atan2(d.x);
                sc += l * a.cos();
                ss += l * a.sin();
            }
        }
    }
    let rot = ss.atan2(sc) / 4.0;
    let all: Vec<Point> = runs.iter().flat_map(|r| r.iter().copied()).collect();
    if rot.abs() < 2f64.to_radians()
        && let Some(p) = rect_at(&all, 0.0, tol)
    {
        return Some(p);
    }
    rect_at(&all, rot, tol)
}

/// Fraction of the pixels well inside `p` whose region is allowed.
fn covered(p: &Prim, region: &[u32], w: usize, h: usize, allowed: &[u32]) -> f64 {
    let (c, ext) = extent(p);
    let x0 = (c.x - ext).floor().max(0.0) as usize;
    let y0 = (c.y - ext).floor().max(0.0) as usize;
    let x1 = ((c.x + ext).ceil().max(0.0) as usize).min(w);
    let y1 = ((c.y + ext).ceil().max(0.0) as usize).min(h);
    let (mut n, mut ok) = (0usize, 0usize);
    for y in y0..y1 {
        for x in x0..x1 {
            if p.sdf(Point::new(x as f64 + 0.5, y as f64 + 0.5)) < -0.7 {
                n += 1;
                ok += allowed.contains(&region[y * w + x]) as usize;
            }
        }
    }
    if n == 0 { 0.0 } else { ok as f64 / n as f64 }
}

/// Completions for every region (`None`: keep the traced outline).
pub fn complete(
    topo: &Topo,
    region: &[u32],
    segs: &[Vec<PathSeg>],
    hidden: &[bool],
    tol: f64,
) -> Vec<Option<Completion>> {
    let pts: Vec<Vec<Point>> = segs.par_iter().map(|s| curve_points(s)).collect();
    (0..topo.regions.len())
        .into_par_iter()
        .map(|r| complete_one(r as u32, topo, region, segs, &pts, hidden, tol))
        .collect()
}

/// Keys of the runs of a single closed curve cut at its corners: not regions.
const PSEUDO: u32 = u32::MAX - 64;

fn complete_one(
    r: u32,
    topo: &Topo,
    region: &[u32],
    segs: &[Vec<PathSeg>],
    pts: &[Vec<Point>],
    hidden: &[bool],
    tol: f64,
) -> Option<Completion> {
    if hidden[r as usize] {
        return None;
    }
    let loops = &topo.regions[r as usize].loops;
    let outer = loops.first()?;
    // Tiny or very fragmented regions (texture, photos) are not worth the search.
    if outer.parts.len() > 16 || outer.area < 64.0 {
        return None;
    }
    let other = |ci: u32| {
        let c = &topo.curves[ci as usize];
        if c.left == r { c.right } else { c.left }
    };
    // The outline in loop order, each run keyed by the neighbour across it. A single closed
    // curve (already a figure when it fits one) is cut at its corners instead, for differences.
    let runs: Vec<(u32, Vec<Point>)> = if let [(ci, _)] = outer.parts[..] {
        let runs = corner_runs(&segs[ci as usize]);
        if runs.len() > 16 {
            return None;
        }
        runs.into_iter()
            .enumerate()
            .map(|(k, p)| (PSEUDO + k as u32, p))
            .collect()
    } else {
        outer
            .parts
            .iter()
            .map(|&(ci, rev)| {
                let mut p = pts[ci as usize].clone();
                if rev {
                    p.reverse();
                }
                (other(ci), p)
            })
            .collect()
    };
    if runs.len() < 2 {
        return None;
    }
    let pseudo = outer.parts.len() == 1;
    let all: Vec<Point> = runs.iter().flat_map(|(_, p)| p.iter().copied()).collect();
    // Junctions bend the traced outline a little: same tolerance as for completions.
    if !pseudo
        && let Some(prim) = closed_prim(&all, tol * 2.0).or_else(|| rect_prim(&all, tol * 2.0))
    {
        return Some(Completion {
            prim,
            fronts: Vec::new(),
            cut: None,
        });
    }

    // Neighbours that may take the missing part: any but the outside. One drawn above this
    // region (occlusion) must be drawn and not around it; one below (subtraction) may be any.
    let encloses = |n: u32| {
        topo.regions[n as usize].loops[1..]
            .iter()
            .any(|lp| lp.parts.iter().any(|&(ci, _)| other_of(topo, ci, n) == r))
    };
    let mut nbs: Vec<u32> = runs.iter().map(|(n, _)| *n).filter(|&n| n != OUT).collect();
    nbs.sort_unstable();
    nbs.dedup();
    let in_front = |n: u32| !hidden[n as usize] && !encloses(n);
    let inside: Vec<u32> = loops[1..]
        .iter()
        .flat_map(|lp| lp.parts.iter().map(|&(ci, _)| other(ci)))
        .collect();
    let mut sets: Vec<Vec<u32>> = nbs.iter().map(|&n| vec![n]).collect();
    if nbs.len() <= 6 {
        for i in 0..nbs.len() {
            for j in i + 1..nbs.len() {
                sets.push(vec![nbs[i], nbs[j]]);
            }
        }
    }
    let (w, h) = (topo.w, topo.h);
    let mut best: Option<(f64, Completion)> = None;
    for s in sets {
        let vis: Vec<&[Point]> = runs
            .iter()
            .filter(|(n, _)| !s.contains(n))
            .map(|(_, p)| p.as_slice())
            .collect();
        let hid_runs: Vec<&[Point]> = runs
            .iter()
            .filter(|(n, _)| s.contains(n))
            .map(|(_, p)| p.as_slice())
            .collect();
        let hid: Vec<Point> = hid_runs.iter().flat_map(|p| p.iter().copied()).collect();
        let vis_pts: Vec<Point> = vis.iter().flat_map(|p| p.iter().copied()).collect();
        if vis_pts.len() < 8 || hid.is_empty() {
            continue;
        }
        let vis_len: f64 = vis.iter().map(|p| run_len(p)).sum();
        for prim in figures(&vis_pts, &vis, tol) {
            let frac = vis_len / prim.perimeter();
            if frac < 0.5 || best.as_ref().is_some_and(|b| b.0 >= frac) {
                continue;
            }
            // The missing boundary must bite into the figure.
            let d: Vec<f64> = hid.iter().map(|&q| prim.sdf(q)).collect();
            let mean = d.iter().sum::<f64>() / d.len() as f64;
            if d.iter().any(|&v| v > tol) || mean > -0.5 {
                continue;
            }
            // Occlusion: what is missing is covered by the shapes in front.
            if !pseudo && s.iter().all(|&n| in_front(n)) {
                let mut allowed = s.clone();
                allowed.push(r);
                allowed.extend_from_slice(&inside);
                if covered(&prim, region, w, h, &allowed) >= 0.995 {
                    best = Some((
                        frac,
                        Completion {
                            prim,
                            fronts: s.clone(),
                            cut: None,
                        },
                    ));
                    continue;
                }
            }
            // Subtraction: the bite is itself a figure and the region is exactly the
            // difference of the two.
            if hid.len() >= 8
                && let Some(cut) = figures(&hid, &hid_runs, tol)
                    .into_iter()
                    .find(|c| difference_matches(&prim, c, region, w, h, r))
            {
                best = Some((
                    frac,
                    Completion {
                        prim,
                        fronts: Vec::new(),
                        cut: Some(cut),
                    },
                ));
            }
        }
    }
    best.map(|b| b.1)
}

/// Figures through points (circle, else ellipse; and rectangle), simplest first.
fn figures(pts: &[Point], runs: &[&[Point]], tol: f64) -> Vec<Prim> {
    let fits = |p: &Prim| pts.iter().all(|&q| p.sdf(q).abs() <= tol);
    let circle = fit_circle(pts)
        .map(|(c, r)| Prim::Circle { c, r })
        .filter(fits);
    let ellipse = if circle.is_none() {
        fit_ellipse(pts).filter(fits)
    } else {
        None
    };
    [circle, ellipse, rect_of_runs(runs, tol * 2.0)]
        .into_iter()
        .flatten()
        .collect()
}

/// Whether region `r` is exactly `base` minus `cut`, pixel by pixel away from the outlines.
fn difference_matches(base: &Prim, cut: &Prim, region: &[u32], w: usize, h: usize, r: u32) -> bool {
    let (c, ext) = extent(base);
    let x0 = (c.x - ext).floor().max(0.0) as usize;
    let y0 = (c.y - ext).floor().max(0.0) as usize;
    let x1 = ((c.x + ext).ceil().max(0.0) as usize).min(w);
    let y1 = ((c.y + ext).ceil().max(0.0) as usize).min(h);
    let (mut keep, mut keep_ok, mut gone, mut gone_ok) = (0usize, 0usize, 0usize, 0usize);
    for y in y0..y1 {
        for x in x0..x1 {
            let q = Point::new(x as f64 + 0.5, y as f64 + 0.5);
            if base.sdf(q) >= -0.7 {
                continue;
            }
            let dc = cut.sdf(q);
            let mine = region[y * w + x] == r;
            if dc > 0.7 {
                keep += 1;
                keep_ok += mine as usize;
            } else if dc < -0.7 {
                gone += 1;
                gone_ok += !mine as usize;
            }
        }
    }
    gone >= 16
        && keep > 0
        && keep_ok as f64 >= 0.995 * keep as f64
        && gone_ok as f64 >= 0.995 * gone as f64
}

fn extent(p: &Prim) -> (Point, f64) {
    match *p {
        Prim::Circle { c, r } => (c, r),
        Prim::Ellipse { c, rx, ry, .. } => (c, rx.max(ry)),
        Prim::Rect { c, w, h, .. } => (c, 0.5 * w.hypot(h)),
    }
}

fn other_of(topo: &Topo, ci: u32, r: u32) -> u32 {
    let c = &topo.curves[ci as usize];
    if c.left == r { c.right } else { c.left }
}
