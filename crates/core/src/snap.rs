//! Optional geometric clean-up after fitting.
//!
//! - Curves at least 8 px long that stay within half the tolerance of their chord, going
//!   forward along it, become straight segments.
//! - Straight segments nearly horizontal or vertical become exactly so; straight segments
//!   nearly parallel or perpendicular to a direction other segments share take that
//!   direction; parallel ones nearly on the same line, near each other, end up on it.
//!   Their end points move (all curves meeting there follow, so both regions
//!   along a shared edge stay joined); the control point next to a moved end point of a
//!   curve moves with it, which keeps the tangent.
//! - Rectangles and ellipses turn to the same directions.
//! - Circles and ellipses with nearly the same centre become concentric; circles of
//!   nearly the same radius get the same radius.
//!
//! No turn exceeds 3°, no end point moves by more than 4 × the fitting tolerance (at least
//! 2.5 px), and points on the image frame stay.

use crate::doc::Prim;
use crate::fit::{Fitted, loop_path, prim_segs};
use crate::topo::RegionLoops;
use kurbo::{BezPath, ParamCurve, PathSeg, Point, Shape as _, Vec2};
use std::collections::HashMap;
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};

/// Largest turn, in radians, a segment or figure may take to snap.
const MAX_TURN: f64 = 3.0 * std::f64::consts::PI / 180.0;

/// Signed difference `a - b` modulo 90°, in (-45°, 45°].
fn diff90(a: f64, b: f64) -> f64 {
    let d = (a - b).rem_euclid(FRAC_PI_2);
    if d > FRAC_PI_4 { d - FRAC_PI_2 } else { d }
}

/// A direction family modulo 90°: lines join it when within [`MAX_TURN`].
struct Family {
    /// Length-weighted sum of (cos 4θ, sin 4θ): the mean of angles modulo 90°.
    sum: Vec2,
    dir: f64,
    count: usize,
    axis: bool,
}

/// Groups directions (angle, weight) modulo 90°, longest first; the axes are a fixed
/// family. Returns each direction's target angle, `None` when it has no partner.
fn families(dirs: &[(f64, f64)]) -> Vec<Option<f64>> {
    let mut fam = vec![Family {
        sum: Vec2::ZERO,
        dir: 0.0,
        count: 0,
        axis: true,
    }];
    let mut order: Vec<usize> = (0..dirs.len()).collect();
    order.sort_by(|&a, &b| dirs[b].1.total_cmp(&dirs[a].1));
    let mut of = vec![0usize; dirs.len()];
    for i in order {
        let (a, wgt) = dirs[i];
        let k = match fam.iter().position(|f| diff90(a, f.dir).abs() <= MAX_TURN) {
            Some(k) => k,
            None => {
                fam.push(Family {
                    sum: Vec2::ZERO,
                    dir: a,
                    count: 0,
                    axis: false,
                });
                fam.len() - 1
            }
        };
        let f = &mut fam[k];
        f.count += 1;
        f.sum += Vec2::new((4.0 * a).cos(), (4.0 * a).sin()) * wgt;
        if !f.axis {
            f.dir = f.sum.y.atan2(f.sum.x) / 4.0;
        }
        of[i] = k;
    }
    of.iter()
        .map(|&k| (fam[k].axis || fam[k].count >= 2).then_some(fam[k].dir))
        .collect()
}

/// The chord of a curve that is nearly straight: at least 8 px long, within `tol / 2` of
/// its chord and moving forward along it.
fn straight(s: PathSeg, tol: f64) -> Option<PathSeg> {
    if matches!(s, PathSeg::Line(_)) {
        return None;
    }
    let (a, b) = (s.start(), s.end());
    let ch = b - a;
    let len = ch.hypot();
    if len < 8.0 {
        return None;
    }
    let mut last = 0.0;
    for k in 1..=16 {
        let q = s.eval(k as f64 / 16.0) - a;
        let along = q.dot(ch) / len;
        if (q.cross(ch) / len).abs() > tol * 0.5 || along < last - 1e-9 {
            return None;
        }
        last = along;
    }
    Some(PathSeg::Line(kurbo::Line::new(a, b)))
}

/// Moves the end points of `segs` found in `moved`, with the neighbouring control points.
fn move_ends(segs: &mut [PathSeg], moved: &HashMap<(u64, u64), Vec2>) {
    let mv = |p: Point| moved.get(&key(p)).copied().unwrap_or(Vec2::ZERO);
    for s in segs {
        match s {
            PathSeg::Line(l) => {
                l.p0 += mv(l.p0);
                l.p1 += mv(l.p1);
            }
            PathSeg::Quad(q) => {
                let (d0, d2) = (mv(q.p0), mv(q.p2));
                q.p0 += d0;
                q.p1 += (d0 + d2) * 0.5;
                q.p2 += d2;
            }
            PathSeg::Cubic(c) => {
                let (d0, d3) = (mv(c.p0), mv(c.p3));
                c.p0 += d0;
                c.p1 += d0;
                c.p2 += d3;
                c.p3 += d3;
            }
        }
    }
}

/// A snapped line: offset along its normal, interval along its direction, first vertex,
/// normal.
type Placed = (f64, f64, f64, usize, Vec2);

fn key(p: Point) -> (u64, u64) {
    (p.x.to_bits(), p.y.to_bits())
}

/// Snaps the fitted curves of a `w`×`h` image in place; `regions` are the loops of the
/// topology (empty: no area check); `tol` is the fitting tolerance.
pub fn snap(f: &mut Fitted, w: usize, h: usize, regions: &[RegionLoops], tol: f64) {
    let orig = f.segs.clone();
    let reach = tol.max(0.5);
    // How far an end point may move when a line turns.
    let shift = (4.0 * tol).max(2.5);
    for (ci, segs) in f.segs.iter_mut().enumerate() {
        if f.prims[ci].is_none() {
            for s in segs.iter_mut() {
                if let Some(l) = straight(*s, tol) {
                    *s = l;
                }
            }
        }
    }
    // Runs of straight segments of free curves turning by at most 2 × MAX_TURN between
    // neighbours: (curve, segment range, chord angle, chord length). A run turns as a whole
    // or not at all (a long, slightly turned line made of pieces must not break).
    let mut lines = Vec::new();
    for (ci, segs) in f.segs.iter().enumerate() {
        if f.prims[ci].is_some() {
            continue;
        }
        let mut si = 0;
        while si < segs.len() {
            let PathSeg::Line(first) = segs[si] else {
                si += 1;
                continue;
            };
            let mut end = si + 1;
            let mut prev = first;
            while let Some(PathSeg::Line(l)) = segs.get(end) {
                let (u, v) = (prev.p1 - prev.p0, l.p1 - l.p0);
                if u.cross(v).atan2(u.dot(v)).abs() > 2.0 * MAX_TURN {
                    break;
                }
                prev = *l;
                end += 1;
            }
            let d = prev.p1 - first.p0;
            if d.hypot() >= 2.0 {
                lines.push((ci, si..end, d.y.atan2(d.x), d.hypot()));
            }
            si = end;
        }
    }
    let figs: Vec<(usize, f64, f64, f64)> = f
        .prims
        .iter()
        .enumerate()
        .filter_map(|(ci, p)| match *p {
            Some(Prim::Rect { w, h, rot, .. }) => Some((ci, rot, 2.0 * (w + h), w.hypot(h) / 2.0)),
            Some(Prim::Ellipse { rx, ry, rot, .. }) if (rx - ry).abs() > 0.05 * rx.max(ry) => {
                Some((ci, rot, 2.0 * (rx + ry), rx.max(ry)))
            }
            _ => None,
        })
        .collect();
    let dirs: Vec<(f64, f64)> = lines
        .iter()
        .map(|l| (l.2, l.3))
        .chain(figs.iter().map(|g| (g.1, g.2)))
        .collect();
    let target = families(&dirs);
    // Turn needed for each; a turn that moves an end point too far is refused.
    let turn = |i: usize, half: f64| -> Option<f64> {
        let t = diff90(target[i]?, dirs[i].0);
        (t.abs() <= MAX_TURN && half * t.sin().abs() <= shift).then_some(t)
    };

    // Vertices of the lines to straighten, with one constraint per line: n·(b − a) = 0.
    let mut vid: HashMap<(u64, u64), usize> = HashMap::new();
    let mut pos: Vec<Point> = Vec::new();
    let mut pinned: Vec<bool> = Vec::new();
    let on_frame = |p: Point| {
        p.x.abs() < 1e-6
            || p.y.abs() < 1e-6
            || (p.x - w as f64).abs() < 1e-6
            || (p.y - h as f64).abs() < 1e-6
    };
    let mut vertex = |p: Point| -> usize {
        *vid.entry(key(p)).or_insert_with(|| {
            pos.push(p);
            pinned.push(on_frame(p));
            pos.len() - 1
        })
    };
    let mut cons: Vec<(usize, usize, Vec2)> = Vec::new();
    // Snapped lines by direction (modulo 180°, in µrad): (offset along the normal,
    // interval along the direction, first vertex, normal).
    let mut by_dir: HashMap<i64, Vec<Placed>> = HashMap::new();
    for (i, (ci, run, a, len)) in lines.iter().enumerate() {
        let Some(t) = turn(i, len / 2.0) else {
            continue;
        };
        let d = (a + t).rem_euclid(std::f64::consts::PI);
        let d = if std::f64::consts::PI - d < 1e-9 {
            d - std::f64::consts::PI
        } else {
            d
        };
        let (u, n) = (Vec2::new(d.cos(), d.sin()), Vec2::new(-d.sin(), d.cos()));
        for si in run.clone() {
            let PathSeg::Line(l) = f.segs[*ci][si] else {
                unreachable!()
            };
            let va = vertex(l.p0);
            cons.push((va, vertex(l.p1), n));
            let (s0, s1) = (u.dot(l.p0.to_vec2()), u.dot(l.p1.to_vec2()));
            by_dir.entry((d * 1e6).round() as i64).or_default().push((
                n.dot(l.p0.to_vec2()),
                s0.min(s1),
                s0.max(s1),
                va,
                n,
            ));
        }
    }
    // Parallel lines nearly on one line, and near each other along it: collinear.
    for group in by_dir.values_mut() {
        group.sort_by(|a, b| a.0.total_cmp(&b.0));
        for i in 0..group.len() {
            let (c, lo, hi, va, n) = group[i];
            for &(c2, lo2, hi2, vb, _) in &group[i + 1..] {
                if c2 - c > reach {
                    break;
                }
                let gap = (lo2 - hi).max(lo - hi2);
                if va != vb && gap <= (hi - lo).max(hi2 - lo2) {
                    cons.push((va, vb, n));
                }
            }
        }
    }
    // Alternating projections. A vertex pulled too far leaves the constraints; a region
    // whose area changes by more than 10 % (a thin band crushed, say) gets its curves back
    // as fitted and its vertices leave the constraints.
    let start = pos.clone();
    let area = |segs: &[Vec<PathSeg>]| -> Vec<f64> {
        regions
            .iter()
            .map(|r| {
                let mut p = BezPath::new();
                for lp in &r.loops {
                    loop_path(&mut p, &lp.parts, segs);
                }
                p.area()
            })
            .collect()
    };
    let before = area(&orig);
    let mut kept = vec![false; f.segs.len()];
    let mut done = false;
    for _ in 0..20 {
        pos.copy_from_slice(&start);
        for _ in 0..50 {
            for &(a, b, n) in &cons {
                let e = n.dot(pos[b] - pos[a]);
                match (pinned[a], pinned[b]) {
                    (false, false) => {
                        pos[a] += n * (e / 2.0);
                        pos[b] -= n * (e / 2.0);
                    }
                    (true, false) => pos[b] -= n * e,
                    (false, true) => pos[a] += n * e,
                    (true, true) => {}
                }
            }
        }
        let far: Vec<bool> = (0..pos.len())
            .map(|v| pos[v].distance(start[v]) > shift)
            .collect();
        let count = cons.len();
        cons.retain(|&(a, b, _)| !far[a] && !far[b]);
        if cons.len() != count {
            continue;
        }
        let moved: HashMap<(u64, u64), Vec2> = start
            .iter()
            .zip(&pos)
            .filter(|(s, p)| s != p)
            .map(|(s, p)| (key(*s), *p - *s))
            .collect();
        let mut segs = f.segs.clone();
        for (ci, ss) in segs.iter_mut().enumerate() {
            if kept[ci] {
                ss.clone_from(&orig[ci]);
            } else if f.prims[ci].is_none() {
                move_ends(ss, &moved);
            }
        }
        let after = area(&segs);
        let mut gone = vec![false; pos.len()];
        let mut bad = false;
        for (r, lp) in regions.iter().enumerate() {
            if (after[r] - before[r]).abs() <= 0.1 * before[r].abs() + 0.5 {
                continue;
            }
            bad = true;
            for &(ci, _) in lp.loops.iter().flat_map(|l| &l.parts) {
                kept[ci as usize] = true;
                for s in orig[ci as usize].iter().chain(&f.segs[ci as usize]) {
                    for p in [s.start(), s.end()] {
                        if let Some(&v) = vid.get(&key(p)) {
                            gone[v] = true;
                        }
                    }
                }
            }
        }
        if !bad {
            f.segs = segs;
            done = true;
            break;
        }
        cons.retain(|&(a, b, _)| !gone[a] && !gone[b]);
    }
    if !done {
        f.segs = orig;
    }

    // Figures: orientation, then shared centres and radii.
    let mut prims = f.prims.clone();
    for (j, &(ci, _, _, half)) in figs.iter().enumerate() {
        if let Some(t) = turn(lines.len() + j, half) {
            match prims[ci].as_mut() {
                Some(Prim::Rect { rot, .. } | Prim::Ellipse { rot, .. }) => *rot += t,
                _ => unreachable!(),
            }
        }
    }
    let round: Vec<usize> = (0..prims.len())
        .filter(|&i| matches!(prims[i], Some(Prim::Circle { .. } | Prim::Ellipse { .. })))
        .collect();
    let centre = |p: &Option<Prim>| match *p {
        Some(Prim::Circle { c, .. } | Prim::Ellipse { c, .. }) => c,
        _ => unreachable!(),
    };
    let radius = |p: &Option<Prim>| match *p {
        Some(Prim::Circle { r, .. }) => Some(r),
        _ => None,
    };
    // Groups by a closeness test (connected components), then applies `set` with the
    // weighted mean of `val` over each group of two or more.
    let group = |prims: &mut Vec<Option<Prim>>,
                 close: &dyn Fn(&Option<Prim>, &Option<Prim>) -> bool,
                 val: &dyn Fn(&Option<Prim>) -> Option<Vec2>,
                 set: &dyn Fn(&mut Prim, Vec2)| {
        let idx: Vec<usize> = round
            .iter()
            .copied()
            .filter(|&i| val(&prims[i]).is_some())
            .collect();
        let mut comp: Vec<usize> = (0..idx.len()).collect();
        fn find(c: &mut [usize], i: usize) -> usize {
            let mut r = i;
            while c[r] != r {
                r = c[r];
            }
            c[i] = r;
            r
        }
        for a in 0..idx.len() {
            for b in a + 1..idx.len() {
                if close(&prims[idx[a]], &prims[idx[b]]) {
                    let (ra, rb) = (find(&mut comp, a), find(&mut comp, b));
                    comp[ra] = rb;
                }
            }
        }
        let mut sums: HashMap<usize, (Vec2, f64, usize)> = HashMap::new();
        for a in 0..idx.len() {
            let p = &prims[idx[a]];
            let wgt = p.as_ref().map_or(0.0, Prim::perimeter);
            let e = sums.entry(find(&mut comp, a)).or_default();
            e.0 += val(p).unwrap_or(Vec2::ZERO) * wgt;
            e.1 += wgt;
            e.2 += 1;
        }
        for a in 0..idx.len() {
            let (s, wgt, n) = sums[&find(&mut comp, a)];
            if n >= 2
                && wgt > 0.0
                && let Some(p) = prims[idx[a]].as_mut()
            {
                set(p, s / wgt);
            }
        }
    };
    group(
        &mut prims,
        &|a, b| centre(a).distance(centre(b)) <= reach,
        &|p| Some(centre(p).to_vec2()),
        &|p, v| match p {
            Prim::Circle { c, .. } | Prim::Ellipse { c, .. } => *c = v.to_point(),
            Prim::Rect { .. } => unreachable!(),
        },
    );
    group(
        &mut prims,
        &|a, b| match (radius(a), radius(b)) {
            (Some(x), Some(y)) => (x - y).abs() <= (0.03 * x.max(y)).min(reach),
            _ => false,
        },
        &|p| radius(p).map(|r| Vec2::new(r, 0.0)),
        &|p, v| {
            if let Prim::Circle { r, .. } = p {
                *r = v.x;
            }
        },
    );
    for (ci, (new, old)) in prims.iter().zip(&f.prims).enumerate() {
        if let Some(pr) = new
            && new != old
        {
            f.segs[ci] = prim_segs(*pr, tol);
        }
    }
    f.prims = prims;
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::Line;

    fn line(a: (f64, f64), b: (f64, f64)) -> PathSeg {
        PathSeg::Line(Line::new(a, b))
    }

    #[test]
    fn nearly_square_corner_becomes_square_and_frame_points_stay() {
        // An L from the top edge of a 100×100 image: down, then right; slightly off.
        let mut f = Fitted {
            segs: vec![vec![
                line((40.0, 0.0), (40.6, 30.0)),
                line((40.6, 30.0), (80.0, 30.8)),
            ]],
            prims: vec![None],
        };
        snap(&mut f, 100, 100, &[], 1.0);
        let PathSeg::Line(a) = f.segs[0][0] else {
            panic!()
        };
        let PathSeg::Line(b) = f.segs[0][1] else {
            panic!()
        };
        assert_eq!(a.p0, Point::new(40.0, 0.0), "frame point kept");
        assert!((a.p1.x - 40.0).abs() < 1e-9, "vertical: {a:?}");
        assert!((b.p0.y - b.p1.y).abs() < 1e-9, "horizontal: {b:?}");
        assert_eq!(a.p1, b.p0, "still joined");
    }

    #[test]
    fn broken_straight_edge_becomes_one_line() {
        // Two pieces of one horizontal edge, 0.3 px apart, joined by a small bump.
        let mut f = Fitted {
            segs: vec![vec![
                line((10.0, 50.0), (40.0, 50.1)),
                PathSeg::Cubic(kurbo::CubicBez::new(
                    (40.0, 50.1),
                    (42.0, 49.0),
                    (44.0, 49.0),
                    (46.0, 50.3),
                )),
                line((46.0, 50.3), (80.0, 50.4)),
            ]],
            prims: vec![None],
        };
        snap(&mut f, 100, 100, &[], 0.5);
        let ys: Vec<f64> = [0, 2]
            .iter()
            .flat_map(|&i| [f.segs[0][i].start().y, f.segs[0][i].end().y])
            .collect();
        assert!(ys.iter().all(|y| (y - ys[0]).abs() < 1e-6), "{ys:?}");
        assert_eq!(f.segs[0][1].start(), f.segs[0][0].end(), "still joined");
    }

    #[test]
    fn turned_square_takes_one_direction() {
        // Four sides near 20°, each a little off: all become parallel or perpendicular.
        let r =
            |deg: f64, len: f64| Vec2::new(deg.to_radians().cos(), deg.to_radians().sin()) * len;
        let p0 = Point::new(30.0, 30.0);
        let p1 = p0 + r(19.0, 40.0);
        let p2 = p1 + r(111.0, 40.0);
        let p3 = p2 + r(200.5, 40.0);
        let mut f = Fitted {
            segs: vec![vec![
                line(p0.into(), p1.into()),
                line(p1.into(), p2.into()),
                line(p2.into(), p3.into()),
                line(p3.into(), p0.into()),
            ]],
            prims: vec![None],
        };
        snap(&mut f, 200, 200, &[], 1.0);
        let angles: Vec<f64> = f.segs[0]
            .iter()
            .map(|s| {
                let d = s.end() - s.start();
                d.y.atan2(d.x)
            })
            .collect();
        for a in &angles {
            assert!(diff90(*a, angles[0]).abs() < 1e-6, "{angles:?}");
        }
        assert!(
            diff90(angles[0], 0.0).abs() > 0.3,
            "keeps its own direction"
        );
    }

    #[test]
    fn rings_become_concentric_and_dots_equal() {
        let c = |x: f64, y: f64, r: f64| {
            Some(Prim::Circle {
                c: Point::new(x, y),
                r,
            })
        };
        let prims = vec![
            c(50.0, 50.0, 30.0),
            c(50.3, 49.8, 20.0),
            c(10.0, 10.0, 4.0),
            c(90.0, 10.0, 4.08),
        ];
        let mut f = Fitted {
            segs: prims.iter().map(|p| prim_segs(p.unwrap(), 0.5)).collect(),
            prims,
        };
        snap(&mut f, 100, 100, &[], 0.5);
        let Some(Prim::Circle { c: a, .. }) = f.prims[0] else {
            panic!()
        };
        let Some(Prim::Circle { c: b, .. }) = f.prims[1] else {
            panic!()
        };
        assert_eq!(a, b);
        let Some(Prim::Circle { r: r1, .. }) = f.prims[2] else {
            panic!()
        };
        let Some(Prim::Circle { r: r2, .. }) = f.prims[3] else {
            panic!()
        };
        assert_eq!(r1, r2);
        assert!(r1 > 4.0 && r1 < 4.08);
    }
}
