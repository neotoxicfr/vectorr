//! Centre-line vectorisation for sketches, plans and handwriting: open strokes that follow
//! the middle of the lines instead of filled outlines.
//!
//! Steps: luma over white → binarisation (global Otsu on clean images, Sauvola otherwise) →
//! distance transform and thinning → skeleton graph (spur pruning, close junctions merged,
//! branches that continue each other joined) → sub-pixel recentring on the ink profile →
//! tip extension, corners → `kurbo::fit_to_bezpath`.

mod skeleton;

use crate::color::{linear_to_srgb, linear_to_srgb_f};
use crate::doc::{Paint, Shape, Stroke, VectorDoc};
use crate::pipeline::{Background, Settings};
use crate::{Error, Raster};
use kurbo::simplify::SimplifyBezPath;
use kurbo::{Affine, BezPath, Line, PathSeg, Point, Rect, Shape as _, Vec2};
use rayon::prelude::*;
use skeleton::NONE;
use std::collections::HashMap;
use std::time::Instant;

#[inline]
fn lerp(a: f64, b: f64, t: f32) -> f64 {
    a + (b - a) * t.clamp(0.0, 1.0) as f64
}

/// Ink coverage and colour of the working image.
struct Ink {
    w: usize,
    h: usize,
    /// 0 = paper, 1 = full ink.
    cov: Vec<f32>,
    /// Colour composited over white, linear RGB.
    rgb: Vec<[f32; 3]>,
    /// Typical colours (linear RGB) of the paper and of the ink.
    paper: [f32; 3],
    ink: [f32; 3],
    /// Light lines on a dark ground.
    inverted: bool,
}

impl Ink {
    /// Bilinear coverage at a point in pixel units (pixel centres at +0.5), 0 outside.
    fn at(&self, p: Point) -> f64 {
        let (x, y) = (p.x - 0.5, p.y - 0.5);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let get = |xi: f64, yi: f64| -> f64 {
            if xi < 0.0 || yi < 0.0 || xi >= self.w as f64 || yi >= self.h as f64 {
                0.0
            } else {
                self.cov[yi as usize * self.w + xi as usize] as f64
            }
        };
        let top = get(x0, y0) * (1.0 - fx) + get(x0 + 1.0, y0) * fx;
        let bot = get(x0, y0 + 1.0) * (1.0 - fx) + get(x0 + 1.0, y0 + 1.0) * fx;
        top * (1.0 - fy) + bot * fy
    }

    fn pixel(&self, p: Point) -> Option<usize> {
        let (x, y) = (p.x.floor(), p.y.floor());
        (x >= 0.0 && y >= 0.0 && x < self.w as f64 && y < self.h as f64)
            .then(|| y as usize * self.w + x as usize)
    }
}

/// Otsu threshold on a 256-bin histogram: (threshold bin, separability η, dark mean, light
/// mean, dark count, light count). The dark class is `bin <= threshold`.
fn otsu(hist: &[u64; 256]) -> (usize, f64, f64, f64, f64, f64) {
    let total: f64 = hist.iter().sum::<u64>() as f64;
    let sum: f64 = hist
        .iter()
        .enumerate()
        .map(|(i, &c)| i as f64 * c as f64)
        .sum();
    let mean = sum / total;
    let var: f64 = hist
        .iter()
        .enumerate()
        .map(|(i, &c)| (i as f64 - mean).powi(2) * c as f64)
        .sum::<f64>()
        / total;
    let (mut w0, mut s0) = (0.0, 0.0);
    let mut best = (0, 0.0, 0.0, 0.0, 0.0, 0.0);
    let mut best_b = -1.0;
    for (t, &c) in hist.iter().enumerate() {
        w0 += c as f64;
        s0 += t as f64 * c as f64;
        let w1 = total - w0;
        if w0 == 0.0 || w1 == 0.0 {
            continue;
        }
        let (m0, m1) = (s0 / w0, (sum - s0) / w1);
        let b = w0 * w1 * (m0 - m1).powi(2) / (total * total);
        if b > best_b {
            best_b = b;
            best = (t, 0.0, m0, m1, w0, w1);
        }
    }
    best.1 = if var > 0.0 { best_b / var } else { 0.0 };
    best
}

/// Separability above which the global threshold is trusted (clean scans, renders).
const CLEAN: f64 = 0.8;

/// Binarises the image. `None` when there is no visible ink.
fn prepare(src: &Raster) -> Option<(Ink, Vec<bool>)> {
    let (w, h) = (src.w as usize, src.h as usize);
    let rgb: Vec<[f32; 3]> = src
        .px
        .par_iter()
        .map(|p| {
            let a = p[3].clamp(0.0, 1.0);
            [0, 1, 2].map(|i| p[i] * a + 1.0 - a)
        })
        .collect();
    let luma: Vec<f32> = rgb
        .par_iter()
        .map(|c| {
            let s = c.map(linear_to_srgb_f);
            0.2126 * s[0] + 0.7152 * s[1] + 0.0722 * s[2]
        })
        .collect();
    let mut hist = [0u64; 256];
    for &l in &luma {
        hist[(l.clamp(0.0, 1.0) * 255.0 + 0.5) as usize] += 1;
    }
    let (t, eta, m0, m1, n0, n1) = otsu(&hist);
    if (m1 - m0) / 255.0 < 0.12 {
        return None;
    }
    // Paper is the larger class; ink is what differs from it.
    let inverted = n0 > n1;
    let dark: Vec<f32> = luma
        .iter()
        .map(|&l| if inverted { l } else { 1.0 - l })
        .collect();
    let td = if inverted {
        (t as f32 + 0.5) / 255.0
    } else {
        1.0 - (t as f32 + 0.5) / 255.0
    };
    let mask: Vec<bool> = if eta >= CLEAN {
        dark.iter().map(|&d| d > td).collect()
    } else {
        sauvola(&dark, w, h, td)
    };
    // Coverage scale: median darkness of the paper → 0, 80th percentile of the ink → 1.
    let pct = |sel: bool, q: f64| -> f32 {
        let mut hd = [0u64; 256];
        let mut n = 0u64;
        for (d, &m) in dark.iter().zip(&mask) {
            if m == sel {
                hd[(d.clamp(0.0, 1.0) * 255.0 + 0.5) as usize] += 1;
                n += 1;
            }
        }
        let goal = (n as f64 * q) as u64;
        let mut acc = 0;
        for (i, &c) in hd.iter().enumerate() {
            acc += c;
            if acc > goal {
                return i as f32 / 255.0;
            }
        }
        1.0
    };
    let (d_bg, d_ink) = (pct(false, 0.5), pct(true, 0.8));
    if d_ink - d_bg < 0.05 {
        return None;
    }
    let cov: Vec<f32> = dark
        .iter()
        .map(|&d| ((d - d_bg) / (d_ink - d_bg)).clamp(0.0, 1.0))
        .collect();
    let mean = |sel: &dyn Fn(usize) -> bool| -> Option<[f32; 3]> {
        let (mut s, mut n) = ([0.0f64; 3], 0usize);
        for (i, c) in rgb.iter().enumerate() {
            if sel(i) {
                for k in 0..3 {
                    s[k] += c[k] as f64;
                }
                n += 1;
            }
        }
        (n > 0).then(|| s.map(|v| (v / n as f64) as f32))
    };
    let paper = mean(&|i| !mask[i]).unwrap_or([1.0; 3]);
    let ink = mean(&|i| cov[i] >= 0.8)
        .or_else(|| mean(&|i| mask[i]))
        .unwrap_or([0.0; 3]);
    Some((
        Ink {
            w,
            h,
            cov,
            rgb,
            paper,
            ink,
            inverted,
        },
        mask,
    ))
}

/// Sauvola thresholding of darkness `dark` (window about 1/30 of the short side). Pixels
/// much darker than the global threshold `td` are ink whatever their surroundings.
fn sauvola(dark: &[f32], w: usize, h: usize, td: f32) -> Vec<bool> {
    let r = (w.min(h) / 60).max(7);
    let (iw, ih) = (w + 1, h + 1);
    let mut s1 = vec![0.0f64; iw * ih];
    let mut s2 = vec![0.0f64; iw * ih];
    for y in 0..h {
        let (mut a, mut b) = (0.0, 0.0);
        for x in 0..w {
            let v = 1.0 - dark[y * w + x] as f64;
            a += v;
            b += v * v;
            s1[(y + 1) * iw + x + 1] = s1[y * iw + x + 1] + a;
            s2[(y + 1) * iw + x + 1] = s2[y * iw + x + 1] + b;
        }
    }
    let strong = 1.0 - (1.0 - td) * 0.5;
    (0..w * h)
        .into_par_iter()
        .map(|i| {
            let (x, y) = (i % w, i / w);
            let (x0, x1) = (x.saturating_sub(r), (x + r + 1).min(w));
            let (y0, y1) = (y.saturating_sub(r), (y + r + 1).min(h));
            let n = ((x1 - x0) * (y1 - y0)) as f64;
            let rect =
                |s: &[f64]| s[y1 * iw + x1] - s[y0 * iw + x1] - s[y1 * iw + x0] + s[y0 * iw + x0];
            let m = rect(&s1) / n;
            let sd = (rect(&s2) / n - m * m).max(0.0).sqrt();
            let v = 1.0 - dark[i] as f64;
            v < m * (1.0 + 0.2 * (sd / 0.5 - 1.0)) || dark[i] > strong
        })
        .collect()
}

/// Knobs derived from the settings.
struct Opts {
    /// Spurs shorter than this many local thicknesses are removed.
    prune: f64,
    /// Strokes shorter than this many widths are dropped.
    min_len: f64,
    /// Smallest dot diameter kept (px).
    dot: f64,
    /// Largest bend (radians) for two branches to be joined through a junction.
    join: f64,
    /// Turning angle (radians) that makes a corner.
    corner: f64,
    /// Fitting tolerance (px).
    tol: f64,
    /// Smoothing passes.
    iters: usize,
}

impl Opts {
    fn new(s: &Settings) -> Self {
        Self {
            prune: lerp(3.0, 1.2, s.detail),
            min_len: lerp(2.5, 0.8, s.detail),
            dot: lerp(5.0, 1.5, s.detail),
            join: lerp(60.0, 35.0, s.corners).to_radians(),
            corner: lerp(80.0, 30.0, s.corners).to_radians(),
            tol: lerp(0.3, 1.5, s.smoothness),
            iters: 1 + (s.smoothness.clamp(0.0, 1.0) * 4.0).round() as usize,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum End {
    Tip,
    Junction,
}

/// An ordered run of skeleton points to turn into one stroke.
struct Chain {
    pts: Vec<Point>,
    /// Local thickness per point (from the distance transform).
    th: Vec<f64>,
    /// Points placed by the graph (junction centres): not recentred.
    fixed: Vec<bool>,
    closed: bool,
    ends: [End; 2],
}

fn arc_len(p: &[Point]) -> f64 {
    p.windows(2).map(|w| w[0].distance(w[1])).sum()
}

/// Point at arc distance `d` along `p` (clamped to the last point).
fn at_dist(p: &[Point], d: f64) -> Point {
    let mut acc = 0.0;
    for w in p.windows(2) {
        let l = w[0].distance(w[1]);
        if acc + l >= d && l > 0.0 {
            return w[0].lerp(w[1], (d - acc) / l);
        }
        acc += l;
    }
    *p.last().unwrap_or(&Point::ZERO)
}

/// The skeleton turned into chains of points.
fn chains(ink_mask: &[bool], w: usize, h: usize, o: &Opts) -> (Vec<Chain>, Vec<(Point, f64)>) {
    let dt = skeleton::distance(ink_mask, w, h);
    let img = skeleton::thin(ink_mask, w, h);
    let pw = w + 2;
    let g = skeleton::graph(&img, pw);
    let point = |i: usize| -> (Point, f64) {
        let (x, y) = (i % pw - 1, i / pw - 1);
        let t = (2.0 * dt[y * w + x] as f64 - 1.0).max(1.0);
        (Point::new(x as f64 + 0.5, y as f64 + 0.5), t)
    };
    let nn = g.nodes.len();
    let mut pos: Vec<Point> = Vec::with_capacity(nn);
    let mut thick: Vec<f64> = Vec::with_capacity(nn);
    for n in &g.nodes {
        let mut c = Vec2::ZERO;
        let mut t: f64 = 1.0;
        for &i in &n.px {
            let (p, ti) = point(i);
            c += p.to_vec2();
            t = t.max(ti);
        }
        pos.push((c / n.px.len() as f64).to_point());
        thick.push(t);
    }
    struct E {
        a: usize,
        b: usize,
        pts: Vec<Point>,
        th: Vec<f64>,
        len: f64,
        alive: bool,
    }
    let mut edges: Vec<E> = g
        .edges
        .iter()
        .map(|e| {
            let (pts, th): (Vec<Point>, Vec<f64>) = e.px.iter().map(|&i| point(i)).unzip();
            E {
                a: e.a,
                b: e.b,
                len: arc_len(&pts),
                pts,
                th,
                alive: true,
            }
        })
        .collect();
    // Node merging (close junctions) through a union-find on node ids.
    let mut rep: Vec<usize> = (0..nn).collect();
    fn find(rep: &mut [usize], mut k: usize) -> usize {
        while rep[k] != k {
            rep[k] = rep[rep[k]];
            k = rep[k];
        }
        k
    }
    let degrees = |edges: &[E]| {
        let mut d = vec![0usize; nn];
        for e in edges.iter().filter(|e| e.alive && e.a != NONE) {
            d[e.a] += 1;
            d[e.b] += 1;
        }
        d
    };
    let orig = degrees(&edges);
    for _ in 0..4 {
        let mut changed = false;
        let deg = degrees(&edges);
        for e in edges.iter_mut().filter(|e| e.alive && e.a != NONE) {
            let spur = if deg[e.a] == 1 && deg[e.b] >= 3 {
                Some(e.b)
            } else if deg[e.b] == 1 && deg[e.a] >= 3 {
                Some(e.a)
            } else {
                None
            };
            let short_loop = e.a == e.b && e.len < 2.0 * thick[e.a];
            if spur.is_some_and(|j| e.len < o.prune * thick[j]) || short_loop {
                e.alive = false;
                changed = true;
            }
        }
        let deg = degrees(&edges);
        for k in 0..edges.len() {
            let e = &edges[k];
            if !e.alive || e.a == NONE || e.a == e.b || deg[e.a] < 3 || deg[e.b] < 3 {
                continue;
            }
            if e.len < thick[e.a].max(thick[e.b]) {
                let (a, b) = (e.a, e.b);
                let (ra, rb) = (find(&mut rep, a), find(&mut rep, b));
                if ra == rb {
                    continue;
                }
                rep[rb] = ra;
                pos[ra] = pos[ra].midpoint(pos[rb]);
                thick[ra] = thick[ra].max(thick[rb]);
                edges[k].alive = false;
                for e in edges.iter_mut().filter(|e| e.a != NONE) {
                    e.a = find(&mut rep, e.a);
                    e.b = find(&mut rep, e.b);
                }
                changed = true;
                break;
            }
        }
        if !changed {
            break;
        }
    }
    let deg = degrees(&edges);
    // Dots: isolated pixels, and junctions whose branches were all spurs (small blobs). The tip
    // of a pruned spur is not one.
    let mut dots = Vec::new();
    for n in 0..nn {
        if find(&mut rep, n) == n && deg[n] == 0 && orig[n] != 1 {
            dots.push((pos[n], thick[n]));
        }
    }
    // Branch directions and joins at junctions.
    let mut ends_at: Vec<Vec<(usize, usize)>> = vec![Vec::new(); nn];
    for (k, e) in edges
        .iter()
        .enumerate()
        .filter(|(_, e)| e.alive && e.a != NONE)
    {
        ends_at[e.a].push((k, 0));
        ends_at[e.b].push((k, 1));
    }
    let away = |k: usize, side: usize| -> Vec<Point> {
        let mut p = edges[k].pts.clone();
        if side == 1 {
            p.reverse();
        }
        p
    };
    let mut link: HashMap<(usize, usize), (usize, usize)> = HashMap::new();
    for (n, ends) in ends_at.iter().enumerate() {
        if ends.len() == 2 {
            link.insert(ends[0], ends[1]);
            link.insert(ends[1], ends[0]);
            continue;
        }
        if ends.len() < 3 {
            continue;
        }
        let r1 = 0.75 * thick[n];
        let r2 = r1 + thick[n].max(3.0);
        let dirs: Vec<Vec2> = ends
            .iter()
            .map(|&(k, s)| {
                let p = away(k, s);
                let l = edges[k].len;
                let (a, b) = if l >= r2 {
                    (at_dist(&p, r1), at_dist(&p, r2))
                } else {
                    (pos[n], *p.last().unwrap())
                };
                let d = b - a;
                if d.hypot() > 1e-9 {
                    d.normalize()
                } else {
                    Vec2::ZERO
                }
            })
            .collect();
        let mut pairs = Vec::new();
        for i in 0..ends.len() {
            for j in i + 1..ends.len() {
                if dirs[i] == Vec2::ZERO || dirs[j] == Vec2::ZERO || ends[i].0 == ends[j].0 {
                    continue;
                }
                let bend = (-dirs[i].dot(dirs[j])).clamp(-1.0, 1.0).acos();
                if bend < o.join {
                    pairs.push((bend, i, j));
                }
            }
        }
        pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut used = vec![false; ends.len()];
        for (_, i, j) in pairs {
            if !used[i] && !used[j] {
                used[i] = true;
                used[j] = true;
                link.insert(ends[i], ends[j]);
                link.insert(ends[j], ends[i]);
            }
        }
    }
    // Walk the links into chains.
    let node_at = |k: usize, side: usize| if side == 0 { edges[k].a } else { edges[k].b };
    let cut = |n: usize| deg[n] >= 3;
    let mut used = vec![false; edges.len()];
    let mut out = Vec::new();
    let walk = |start: (usize, usize), used: &mut Vec<bool>| -> Chain {
        let mut c = Chain {
            pts: Vec::new(),
            th: Vec::new(),
            fixed: Vec::new(),
            closed: false,
            ends: [End::Tip; 2],
        };
        let n0 = node_at(start.0, start.1);
        c.ends[0] = if deg[n0] == 1 {
            End::Tip
        } else {
            End::Junction
        };
        let (mut k, mut side) = start;
        loop {
            used[k] = true;
            let n_in = node_at(k, side);
            let mut p = away(k, side);
            let mut t = edges[k].th.clone();
            if side == 1 {
                t.reverse();
            }
            let n_out = node_at(k, 1 - side);
            let trim = |p: &mut Vec<Point>, t: &mut Vec<f64>, n: usize, head: bool| {
                let r = 0.75 * thick[n];
                while p.len() > 1 {
                    let q = if head { p[0] } else { p[p.len() - 1] };
                    if q.distance(pos[n]) >= r {
                        break;
                    }
                    if head {
                        p.remove(0);
                        t.remove(0);
                    } else {
                        p.pop();
                        t.pop();
                    }
                }
            };
            if cut(n_in) {
                trim(&mut p, &mut t, n_in, true);
                if c.pts.is_empty() {
                    c.pts.push(pos[n_in]);
                    c.th.push(thick[n_in]);
                    c.fixed.push(true);
                }
            }
            if cut(n_out) {
                trim(&mut p, &mut t, n_out, false);
            }
            c.fixed.extend(std::iter::repeat_n(false, p.len()));
            c.pts.extend(p);
            c.th.extend(t);
            match link.get(&(k, 1 - side)) {
                Some(&(k2, s2)) if !used[k2] => (k, side) = (k2, s2),
                Some(&(k2, _)) if k2 == start.0 => {
                    c.closed = true;
                    break;
                }
                _ => {
                    c.ends[1] = if deg[n_out] == 1 {
                        End::Tip
                    } else {
                        End::Junction
                    };
                    if cut(n_out) {
                        c.pts.push(pos[n_out]);
                        c.th.push(thick[n_out]);
                        c.fixed.push(true);
                    }
                    break;
                }
            }
        }
        c
    };
    for k in 0..edges.len() {
        if !edges[k].alive || edges[k].a == NONE || used[k] {
            continue;
        }
        for side in 0..2 {
            if !used[k] && !link.contains_key(&(k, side)) {
                // Start on the free end, walking away from it.
                out.push(walk((k, side), &mut used));
            }
        }
    }
    for k in 0..edges.len() {
        if !edges[k].alive || used[k] {
            continue;
        }
        if edges[k].a == NONE {
            used[k] = true;
            let e = &edges[k];
            out.push(Chain {
                fixed: vec![false; e.pts.len()],
                pts: e.pts.clone(),
                th: e.th.clone(),
                closed: true,
                ends: [End::Tip; 2],
            });
        } else {
            let mut c = walk((k, 0), &mut used);
            c.closed = true;
            out.push(c);
        }
    }
    (out, dots)
}

/// Ink profile across the line at `p` along the unit normal `n`: centroid offset and width of
/// the run of ink through `p`. `clean` is false when the run reaches `reach` (another line).
fn profile(ink: &Ink, p: Point, n: Vec2, reach: f64) -> Option<(f64, f64, bool)> {
    const STEP: f64 = 0.25;
    if ink.at(p) < 0.1 {
        return None;
    }
    let (mut sw, mut st, mut clean) = (0.0, 0.0, true);
    for dir in [1.0, -1.0] {
        let mut t = if dir > 0.0 { 0.0 } else { -STEP };
        loop {
            if t.abs() > reach {
                clean = false;
                break;
            }
            let c = ink.at(p + n * t);
            if c < 0.05 {
                break;
            }
            sw += c;
            st += c * t;
            t += dir * STEP;
        }
    }
    Some((st / sw, sw * STEP, clean))
}

fn median(v: &mut [f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    let m = v.len() / 2;
    v.select_nth_unstable_by(m, f64::total_cmp);
    Some(v[m])
}

/// Moves the end of `p` to where the ink stops, minus half the stroke width (round caps).
fn extend_tip(p: &mut Vec<Point>, ink: &Ink, width: f64) {
    let n = p.len();
    if n < 2 {
        return;
    }
    // Direction from a line fitted on the last few widths; the end point projected on it.
    let m = ((3.0 * width).round() as usize).clamp(4, 12).min(n);
    let Some((c, u)) = line_fit(&p[n - m..]) else {
        return;
    };
    let d = if (p[n - 1] - p[n - m]).dot(u) < 0.0 {
        -u
    } else {
        u
    };
    let e = c + d * (p[n - 1] - c).dot(d);
    if ink.at(e) < 0.5 {
        return;
    }
    p[n - 1] = e;
    const STEP: f64 = 0.25;
    let lim = width * 1.5 + 3.0;
    let mut t = 0.0;
    let mut c0 = ink.at(e);
    while t < lim {
        let c1 = ink.at(e + d * (t + STEP));
        if c1 < 0.5 {
            t += STEP * (c0 - 0.5) / (c0 - c1);
            break;
        }
        c0 = c1;
        t += STEP;
    }
    let target = t - width / 2.0;
    let end = e + d * target;
    if target > 0.2 {
        p.push(end);
    } else if target < -0.2 {
        while p.len() > 2 && (p[p.len() - 2] - end).dot(d) >= 0.0 {
            p.pop();
        }
        let last = p.len() - 1;
        p[last] = end;
    }
}

/// Corner indices: turning angle measured `k` samples away above `thr` and locally largest.
fn corners(p: &[Point], closed: bool, k: usize, thr: f64) -> Vec<usize> {
    let n = p.len();
    if n < 2 * k + 1 {
        return Vec::new();
    }
    let turn = |i: usize| -> f64 {
        let (a, b) = if closed {
            (p[(i + n - k) % n], p[(i + k) % n])
        } else if i < k || i + k >= n {
            return 0.0;
        } else {
            (p[i - k], p[i + k])
        };
        let (u, v) = (p[i] - a, b - p[i]);
        u.cross(v).atan2(u.dot(v)).abs()
    };
    let ang: Vec<f64> = (0..n).map(turn).collect();
    let mut out: Vec<usize> = Vec::new();
    for i in 0..n {
        if ang[i] < thr {
            continue;
        }
        let local_max = (1..=k).all(|j| {
            let (l, r) = if closed {
                ((i + n - j) % n, (i + j) % n)
            } else {
                (i.saturating_sub(j), (i + j).min(n - 1))
            };
            ang[i] >= ang[l] && ang[i] > ang[r]
        });
        if local_max && out.last().is_none_or(|&l| i - l > k) {
            out.push(i);
        }
    }
    if closed && out.len() > 1 && out[0] + n - out[out.len() - 1] <= k {
        out.pop();
    }
    out
}

/// Least-squares line through points: (centroid, direction).
fn line_fit(p: &[Point]) -> Option<(Point, Vec2)> {
    if p.len() < 2 {
        return None;
    }
    let c = p.iter().fold(Vec2::ZERO, |s, q| s + q.to_vec2()) / p.len() as f64;
    let (mut xx, mut xy, mut yy) = (0.0, 0.0, 0.0);
    for q in p {
        let d = q.to_vec2() - c;
        xx += d.x * d.x;
        xy += d.x * d.y;
        yy += d.y * d.y;
    }
    let a = 0.5 * (2.0 * xy).atan2(xx - yy);
    Some((c.to_point(), Vec2::new(a.cos(), a.sin())))
}

/// Intersection of the lines fitted on `a` and `b`, unless they are nearly parallel.
fn meet(a: &[Point], b: &[Point]) -> Option<Point> {
    let ((p, u), (q, v)) = (line_fit(a)?, line_fit(b)?);
    let den = u.cross(v);
    if den.abs() < 0.25 {
        return None;
    }
    Some(p + u * ((q - p).cross(v) / den))
}

/// Taubin (λ|μ) smoothing; open runs keep their end points.
fn taubin(p: &mut [Point], closed: bool, iters: usize) {
    let n = p.len();
    if n < 3 {
        return;
    }
    let mut tmp = p.to_vec();
    let range = if closed { 0..n } else { 1..n - 1 };
    for _ in 0..iters {
        for f in [0.5, -0.53] {
            for i in range.clone() {
                let (a, b) = (p[(i + n - 1) % n], p[(i + 1) % n]);
                let l = (a.to_vec2() + b.to_vec2()) * 0.5 - p[i].to_vec2();
                tmp[i] = p[i] + l * f;
            }
            p[range.clone()].copy_from_slice(&tmp[range.clone()]);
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

/// Appends the fit of `p` to `path` (whose current point is `p[0]`). A closed run wraps around
/// and ends back at `p[0]`.
fn fit_run(p: &[Point], closed: bool, tol: f64, path: &mut BezPath) {
    let mut q: Vec<Point> = Vec::with_capacity(p.len());
    for &pt in p {
        if q.last().is_none_or(|l: &Point| l.distance(pt) >= 1e-3) {
            q.push(pt);
        }
    }
    if !closed && q.len() > 1 && p.len() > 1 {
        let last = p[p.len() - 1];
        while q.len() > 1 && q.last().is_some_and(|l| l.distance(last) < 1e-3) {
            q.pop();
        }
        q.push(last);
    }
    if closed {
        while q.len() > 1 && q[q.len() - 1].distance(q[0]) < 1e-3 {
            q.pop();
        }
    }
    let n = q.len();
    if n < 2 {
        if !closed {
            path.line_to(p[p.len() - 1]);
        }
        return;
    }
    let (a, b) = (q[0], q[n - 1]);
    let ch = b - a;
    let len = ch.hypot();
    if !closed
        && (n == 2
            || len > 1e-9
                && q.iter()
                    .all(|r| ((*r - a).cross(ch) / len).abs() < tol * 0.5))
    {
        path.line_to(b);
        return;
    }
    let get = |i: isize| -> Point {
        if closed {
            q[i.rem_euclid(n as isize) as usize]
        } else if i < 0 {
            q[0] + (q[0] - q[1])
        } else if i as usize >= n {
            q[n - 1] + (q[n - 1] - q[n - 2])
        } else {
            q[i as usize]
        }
    };
    let segs = if closed { n } else { n - 1 } as isize;
    let mut spline = BezPath::new();
    spline.move_to(q[0]);
    for i in 0..segs {
        let (p0, p1, p2, p3) = (get(i - 1), get(i), get(i + 1), get(i + 2));
        spline.curve_to(p1 + (p2 - p0) / 6.0, p2 - (p3 - p1) / 6.0, p2);
    }
    let fitted = kurbo::fit_to_bezpath(&SimplifyBezPath::new(&spline), tol);
    for s in fitted.segments() {
        match snap_line(s, tol) {
            PathSeg::Line(l) => path.line_to(l.p1),
            PathSeg::Quad(c) => path.quad_to(c.p1, c.p2),
            PathSeg::Cubic(c) => path.curve_to(c.p1, c.p2, c.p3),
        }
    }
}

fn to_srgb8(c: [f32; 3]) -> [u8; 4] {
    [
        linear_to_srgb(c[0]),
        linear_to_srgb(c[1]),
        linear_to_srgb(c[2]),
        255,
    ]
}

/// One chain → one stroke (or a dot, or nothing when it is noise).
fn stroke(c: &Chain, ink: &Ink, o: &Opts) -> Option<Shape> {
    let n = c.pts.len();
    if n == 0 {
        return None;
    }
    // Sub-pixel recentring on the ink profile, width and colour along the way.
    let mut pts = c.pts.clone();
    let mut widths = Vec::new();
    let mut shifts = Vec::new();
    let (mut col, mut ncol) = ([0.0f64; 3], 0usize);
    for i in 0..n {
        if let Some(px) = ink.pixel(c.pts[i])
            && ink.cov[px] >= 0.75
        {
            for (s, v) in col.iter_mut().zip(ink.rgb[px]) {
                *s += v as f64;
            }
            ncol += 1;
        }
        if c.fixed[i] || n < 3 {
            continue;
        }
        let (a, b) = if c.closed {
            (c.pts[(i + n - 2) % n], c.pts[(i + 2) % n])
        } else {
            (c.pts[i.saturating_sub(2)], c.pts[(i + 2).min(n - 1)])
        };
        let t = b - a;
        if t.hypot() < 1e-9 {
            continue;
        }
        let nrm = t.normalize().turn_90();
        if let Some((off, wd, clean)) = profile(ink, c.pts[i], nrm, c.th[i] * 0.5 + 2.0)
            && clean
        {
            widths.push(wd);
            shifts.push((i, nrm * off.clamp(-1.0, 1.0), wd));
        }
    }
    let width = median(&mut widths.clone())
        .or_else(|| median(&mut c.th.clone()))
        .unwrap_or(1.0)
        .max(0.5);
    // A profile much wider than the stroke cuts across a corner or a blob: its centre is not
    // the line's, keep the skeleton there.
    for (i, d, wd) in shifts {
        if wd < 1.3 * width {
            pts[i] += d;
        }
    }
    let color = if ncol > 0 {
        col.map(|v| (v / ncol as f64) as f32)
    } else {
        ink.ink
    };
    let st = Some(Stroke {
        width: width as f32,
        color: to_srgb8(color),
    });
    let len = arc_len(&pts);
    if len < width * 0.5 && !c.closed {
        if width < o.dot {
            return None;
        }
        let m = pts.iter().fold(Vec2::ZERO, |s, p| s + p.to_vec2()) / n as f64;
        return Some(dot(m.to_point(), width, color));
    }
    if !c.closed {
        if c.ends[1] == End::Tip {
            extend_tip(&mut pts, ink, width);
        }
        if c.ends[0] == End::Tip {
            pts.reverse();
            extend_tip(&mut pts, ink, width);
            pts.reverse();
        }
        if arc_len(&pts) < o.min_len * width {
            return None;
        }
    }
    // Measure turns over more than the chamfer thinning leaves at a sharp corner.
    let k = ((width + 2.0).round() as usize).clamp(3, 8);
    let cs = corners(&pts, c.closed, k, o.corner);
    let mut path = BezPath::new();
    if c.closed && cs.is_empty() {
        taubin(&mut pts, true, o.iters);
        path.move_to(pts[0]);
        fit_run(&pts, true, o.tol, &mut path);
        path.close_path();
    } else {
        if c.closed {
            pts.rotate_left(cs[0]);
            pts.push(pts[0]);
        }
        let n = pts.len();
        let mut cuts: Vec<usize> = if c.closed {
            cs.iter().map(|&i| (i + n - 1 - cs[0]) % (n - 1)).collect()
        } else {
            cs.clone()
        };
        cuts.retain(|&i| i > 0 && i < n - 1);
        cuts.insert(0, 0);
        cuts.push(n - 1);
        // Thinning chamfers sharp corners: put each corner where the sides meet.
        let (h, last) = ((k / 2).max(1), cuts.len() - 1);
        for j in 0..last {
            if j == 0 && !c.closed {
                continue;
            }
            let ci = cuts[j];
            let (lo, e) = if j == 0 {
                (cuts[last - 1], n - 1)
            } else {
                (cuts[j - 1], ci)
            };
            let hi = cuts[j + 1];
            let a = e.saturating_sub(3 * k).max(lo);
            let left = &pts[a..=e.saturating_sub(h).max(a)];
            let right = &pts[(ci + h).min(hi)..=(ci + 3 * k).min(hi)];
            if let Some(q) = meet(left, right)
                && q.distance(pts[ci]) < width
            {
                pts[ci] = q;
                if j == 0 {
                    pts[n - 1] = q;
                }
            }
        }
        for w in cuts.windows(2) {
            taubin(&mut pts[w[0]..=w[1]], false, o.iters);
        }
        path.move_to(pts[0]);
        for w in cuts.windows(2) {
            fit_run(&pts[w[0]..=w[1]], false, o.tol, &mut path);
        }
        if c.closed {
            path.close_path();
        }
    }
    Some(Shape {
        path,
        fill: None,
        stroke: st,
        prim: None,
        cut: None,
    })
}

/// Distance from `q` to the polyline `p`.
fn dist_to(p: &[Point], q: Point) -> f64 {
    p.windows(2)
        .map(|s| {
            let (a, d) = (s[0], s[1] - s[0]);
            let t = if d.hypot2() > 0.0 {
                ((q - a).dot(d) / d.hypot2()).clamp(0.0, 1.0)
            } else {
                0.0
            };
            q.distance(a + d * t)
        })
        .fold(f64::INFINITY, f64::min)
}

/// A filled region that is a line of constant width (a wave drawn with a pen): its centre line
/// stroked with that width, round caps and joins, or `None`. `mask` is the region and `cov`
/// the coverage of its colour (anti-aliased edges), both on a `w`×`h` crop; `outline` the
/// region's fitted outline (all loops) in crop coordinates. Accepted only when every outline
/// point lies half the width away from the centre line (within 1.5 `tol`, `tol` / 2 on average).
pub(crate) fn region_stroke(
    mask: &[bool],
    cov: Vec<f32>,
    (w, h): (usize, usize),
    outline: &[Point],
    s: &Settings,
    tol: f64,
) -> Option<(BezPath, f64)> {
    let o = Opts::new(s);
    let (cs, dots) = chains(mask, w, h, &o);
    if cs.is_empty() || !dots.is_empty() {
        return None;
    }
    let ink = Ink {
        w,
        h,
        cov,
        rgb: vec![[0.0; 3]; w * h],
        paper: [1.0; 3],
        ink: [0.0; 3],
        inverted: false,
    };
    // Every branch (lines crossing each other are branches meeting at junctions), all with
    // the same width.
    let mut path = BezPath::new();
    let mut lines: Vec<Vec<Point>> = Vec::new();
    let mut widths = Vec::new();
    let mut tips = Vec::new();
    for c in &cs {
        // A tiny branch (between two close crossings) may give nothing: the outline check
        // below still holds the result to the region.
        let Some(sh) = stroke(c, &ink, &o) else {
            continue;
        };
        widths.push((sh.stroke?.width as f64, arc_len(&c.pts)));
        let mut v = Vec::new();
        kurbo::flatten(&sh.path, 0.05, |el| match el {
            kurbo::PathEl::MoveTo(p) | kurbo::PathEl::LineTo(p) => v.push(p),
            kurbo::PathEl::ClosePath => {
                if let Some(&f) = v.first() {
                    v.push(f);
                }
            }
            _ => {}
        });
        if v.len() < 2 {
            return None;
        }
        if !c.closed {
            if c.ends[0] == End::Tip {
                tips.push(v[0]);
            }
            if c.ends[1] == End::Tip {
                tips.push(v[v.len() - 1]);
            }
        }
        lines.push(v);
        path.extend(sh.path);
    }
    if lines.is_empty() {
        return None;
    }
    // The width of the longest branch; every branch long enough to measure must agree (a
    // short one between two crossings has no clean profile: drawn at the common width).
    let width = widths.iter().max_by(|a, b| a.1.total_cmp(&b.1))?.0;
    if widths
        .iter()
        .any(|&(wd, len)| len >= 4.0 * width && (wd - width).abs() > tol)
    {
        return None;
    }
    let half = width * 0.5;
    let dist = |q: Point| {
        lines
            .iter()
            .map(|l| dist_to(l, q))
            .fold(f64::INFINITY, f64::min)
    };
    // Both the outline and the centre line carry their own fitting error. The ends must be
    // round: a square end deviates around it by 0.1 of the width on average, steadily, where
    // noise does not (no matter below 1.5 px).
    let (mut sum, mut tip_sum, mut tip_n) = (0.0, 0.0, 0usize);
    for &q in outline {
        let d = (dist(q) - half).abs();
        if d > 1.5 * tol {
            return None;
        }
        sum += d;
        if tips.iter().any(|t| t.distance(q) < width) {
            tip_sum += d;
            tip_n += 1;
        }
    }
    let round_ends = width < 1.5 || tip_n == 0 || tip_sum <= 0.05 * width * tip_n as f64;
    (round_ends && sum <= 0.5 * tol * outline.len() as f64).then_some((path, width))
}

/// A dot: a near-zero-length stroke with round caps.
fn dot(p: Point, width: f64, color: [f32; 3]) -> Shape {
    let mut path = BezPath::new();
    path.move_to(p);
    path.line_to(p + Vec2::new(0.01, 0.0));
    Shape {
        path,
        fill: None,
        stroke: Some(Stroke {
            width: width as f32,
            color: to_srgb8(color),
        }),
        prim: None,
        cut: None,
    }
}

/// Centre-line vectorisation: strokes (open or closed paths, `fill: None`) along the middle
/// of the lines of `src`. Dark lines on light paper; light lines on a dark ground are detected.
/// With [`Background::Keep`] a ground that is not near white is kept as a full-frame
/// rectangle under the strokes.
pub fn vectorize(src: &Raster, s: &Settings) -> Result<VectorDoc, Error> {
    let t0 = Instant::now();
    let mut doc = VectorDoc {
        w: src.w,
        h: src.h,
        ..Default::default()
    };
    if src.px.len() != src.w as usize * src.h as usize {
        return Err(Error::Unsupported(
            "raster size does not match its pixels".into(),
        ));
    }
    if src.is_empty() {
        return Ok(doc);
    }
    let small;
    let work = match s.max_side {
        Some(m) if src.w.max(src.h) > m && m > 0 => {
            small = src.fit_within(m);
            &small
        }
        _ => src,
    };
    let scale = src.w as f64 / work.w as f64;
    if let Some((ink, mask)) = prepare(work) {
        let o = Opts::new(s);
        let (chains, dots) = chains(&mask, ink.w, ink.h, &o);
        if s.background == Background::Keep {
            let bg = to_srgb8(ink.paper);
            if ink.inverted || bg[..3].iter().any(|&c| c < 235) {
                doc.shapes.push(Shape {
                    path: Rect::new(0.0, 0.0, src.w as f64, src.h as f64).to_path(0.1),
                    fill: Some(Paint::Solid(bg)),
                    stroke: None,
                    prim: None,
                    cut: None,
                });
            }
        }
        let mut strokes: Vec<Shape> = chains
            .par_iter()
            .filter_map(|c| stroke(c, &ink, &o))
            .collect();
        strokes.extend(
            dots.iter()
                .filter(|d| d.1 >= o.dot)
                .map(|&(p, t)| dot(p, t, ink.ink)),
        );
        for sh in &mut strokes {
            if scale != 1.0 {
                sh.path.apply_affine(Affine::scale(scale));
                if let Some(st) = &mut sh.stroke {
                    st.width *= scale as f32;
                }
            }
        }
        doc.shapes.extend(strokes);
    }
    let mut count: HashMap<[u8; 4], usize> = HashMap::new();
    for sh in &doc.shapes {
        let c = sh
            .stroke
            .map(|s| s.color)
            .or(sh.fill.as_ref().map(Paint::average));
        if let Some(c) = c {
            *count.entry(c).or_default() += 1;
        }
    }
    let mut pal: Vec<([u8; 4], usize)> = count.into_iter().collect();
    pal.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    doc.palette = pal.into_iter().map(|p| p.0).collect();
    doc.refresh_stats();
    doc.stats.millis = t0.elapsed().as_millis() as u64;
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::{ParamCurve, PathEl};
    use resvg::{tiny_skia, usvg};

    fn draw(body: &str, w: u32, h: u32) -> Raster {
        let text = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}"><rect width="{w}" height="{h}" fill="white"/>{body}</svg>"#
        );
        rasterize(&text, w, h)
    }

    fn rasterize(text: &str, w: u32, h: u32) -> Raster {
        let tree = usvg::Tree::from_str(text, &usvg::Options::default()).unwrap();
        let mut pm = tiny_skia::Pixmap::new(w, h).unwrap();
        let sx = w as f32 / tree.size().width();
        resvg::render(
            &tree,
            tiny_skia::Transform::from_scale(sx, sx),
            &mut pm.as_mut(),
        );
        let mut bytes = Vec::with_capacity((w * h * 4) as usize);
        for p in pm.pixels() {
            let c = p.demultiply();
            bytes.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
        }
        Raster::from_rgba8(w, h, &bytes)
    }

    fn strokes(doc: &VectorDoc) -> Vec<&Shape> {
        doc.shapes.iter().filter(|s| s.stroke.is_some()).collect()
    }

    fn ends(s: &Shape) -> (Point, Point) {
        let segs: Vec<PathSeg> = s.path.segments().collect();
        (segs[0].start(), segs[segs.len() - 1].end())
    }

    fn closed(s: &Shape) -> bool {
        matches!(s.path.elements().last(), Some(PathEl::ClosePath))
    }

    fn near_ends(s: &Shape, a: Point, b: Point, tol: f64) -> bool {
        let (p, q) = ends(s);
        let d = (p.distance(a).max(q.distance(b))).min(p.distance(b).max(q.distance(a)));
        d < tol
    }

    #[test]
    fn thick_line_is_one_stroke() {
        let r = draw(
            r#"<line x1="20" y1="25" x2="110" y2="70" stroke="black" stroke-width="3" stroke-linecap="round"/>"#,
            130,
            100,
        );
        let doc = vectorize(&r, &Settings::default()).unwrap();
        let st = strokes(&doc);
        assert_eq!(st.len(), 1, "{:?}", doc.shapes);
        let (p, q) = ends(st[0]);
        assert!(
            near_ends(st[0], Point::new(20.0, 25.0), Point::new(110.0, 70.0), 1.0),
            "ends {p:?} {q:?}"
        );
        let w = st[0].stroke.unwrap().width;
        assert!((w - 3.0).abs() <= 0.5, "width {w}");
        assert!(st[0].fill.is_none() && !closed(st[0]));
        assert_eq!(st[0].stroke.unwrap().color[..3], [0, 0, 0]);
    }

    #[test]
    fn plus_is_two_strokes() {
        let r = draw(
            r#"<path d="M20 60 H100 M60 20 V100" stroke="black" stroke-width="3" stroke-linecap="round" fill="none"/>"#,
            120,
            120,
        );
        let doc = vectorize(&r, &Settings::default()).unwrap();
        let st = strokes(&doc);
        assert_eq!(st.len(), 2, "{:?}", doc.shapes);
        let h = st
            .iter()
            .any(|s| near_ends(s, Point::new(20.0, 60.0), Point::new(100.0, 60.0), 1.5));
        let v = st
            .iter()
            .any(|s| near_ends(s, Point::new(60.0, 20.0), Point::new(60.0, 100.0), 1.5));
        assert!(
            h && v,
            "{:?}",
            st.iter().map(|s| ends(s)).collect::<Vec<_>>()
        );
        assert!(st.iter().all(|s| !closed(s)));
    }

    #[test]
    fn ring_is_one_closed_path() {
        let r = draw(
            r#"<circle cx="60" cy="60" r="35" stroke="black" stroke-width="4" fill="none"/>"#,
            120,
            120,
        );
        let doc = vectorize(&r, &Settings::default()).unwrap();
        let st = strokes(&doc);
        assert_eq!(st.len(), 1, "{:?}", doc.shapes);
        assert!(closed(st[0]));
        let c = Point::new(60.0, 60.0);
        for seg in st[0].path.segments() {
            for i in 0..8 {
                let d = seg.eval(i as f64 / 8.0).distance(c);
                assert!((d - 35.0).abs() < 1.0, "radius {d}");
            }
        }
        let w = st[0].stroke.unwrap().width;
        assert!((w - 4.0).abs() <= 0.5, "width {w}");
    }

    #[test]
    fn blank_is_empty() {
        let r = Raster::filled(50, 40, [255, 255, 255, 255]);
        let doc = vectorize(&r, &Settings::default()).unwrap();
        assert!(doc.shapes.is_empty());
        assert_eq!((doc.w, doc.h), (50, 40));
        let r = Raster::filled(0, 0, [0, 0, 0, 0]);
        assert!(
            vectorize(&r, &Settings::default())
                .unwrap()
                .shapes
                .is_empty()
        );
    }

    #[test]
    fn light_on_dark_keeps_the_ground() {
        let text = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="60"><rect width="100" height="60" fill="#102030"/><line x1="10" y1="30" x2="90" y2="30" stroke="white" stroke-width="3" stroke-linecap="round"/></svg>"##;
        let doc = vectorize(&rasterize(text, 100, 60), &Settings::default()).unwrap();
        assert!(doc.shapes[0].fill.is_some());
        let st = strokes(&doc);
        assert_eq!(st.len(), 1);
        assert!(st[0].stroke.unwrap().color[..3].iter().all(|&c| c > 240));
    }

    #[test]
    fn diamond_keeps_sharp_corners() {
        let r = draw(
            r#"<path d="M60 20 L100 60 L60 100 L20 60 Z" stroke="black" stroke-width="3.5" stroke-linejoin="round" fill="none"/>"#,
            120,
            120,
        );
        let doc = vectorize(&r, &Settings::default()).unwrap();
        let st = strokes(&doc);
        assert_eq!(st.len(), 1);
        assert!(closed(st[0]));
        let segs: Vec<PathSeg> = st[0].path.segments().collect();
        assert_eq!(segs.len(), 4, "{segs:?}");
        let truth = [(60.0, 20.0), (100.0, 60.0), (60.0, 100.0), (20.0, 60.0)].map(Point::from);
        for s in &segs {
            assert!(matches!(s, PathSeg::Line(_)), "{s:?}");
            let d = truth
                .iter()
                .map(|t| t.distance(s.start()))
                .fold(f64::MAX, f64::min);
            assert!(d < 0.5, "corner {:?} off by {d}", s.start());
        }
    }

    /// `cargo nextest run --release -p vectorr-core sketch_measure --run-ignored only --no-capture`
    #[test]
    #[ignore]
    fn sketch_measure() {
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../corpus/gen/sketch.svg"
        ))
        .unwrap();
        let src = rasterize(&text, 500, 360);
        let t = Instant::now();
        let doc = vectorize(&src, &Settings::default()).unwrap();
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let out = crate::render::render_raster(&doc, Some([255, 255, 255, 255]));
        let ssim = crate::metrics::ssim(&src, &out);
        let svg = crate::export::svg::write(&doc, false);
        let _ = std::fs::create_dir_all(concat!(env!("CARGO_MANIFEST_DIR"), "/../../.tmp"));
        let _ = std::fs::write(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../.tmp/centerline_sketch.svg"
            ),
            svg,
        );
        let _ = image::save_buffer(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../.tmp/centerline_sketch.png"
            ),
            &out.to_rgba8(),
            out.w,
            out.h,
            image::ColorType::Rgba8,
        );
        println!(
            "sketch: {ms:.1} ms, {} strokes, {} nodes, SSIM {ssim:.4}",
            doc.shapes.len(),
            doc.stats.nodes
        );
        let big = rasterize(&text, 2500, 1800);
        let t = Instant::now();
        let doc = vectorize(&big, &Settings::default()).unwrap();
        println!(
            "sketch x5: {:.1} ms, {} strokes",
            t.elapsed().as_secs_f64() * 1000.0,
            doc.shapes.len()
        );
        // Degraded copy: uneven lighting, noise, then JPEG q=60.
        let mut bytes = src.to_rgba8();
        let mut seed = 12345u32;
        for (i, px) in bytes.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let x = (i % 500) as f32 / 500.0;
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (seed >> 24) as f32 / 255.0 * 24.0 - 12.0;
            for c in &mut px[..3] {
                *c = (*c as f32 * (0.55 + 0.45 * x) + noise).clamp(0.0, 255.0) as u8;
            }
        }
        let rgb: Vec<u8> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect();
        let mut jpg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg, 60)
            .encode(&rgb, 500, 360, image::ExtendedColorType::Rgb8)
            .unwrap();
        let bad = crate::decode(&jpg, Some("jpg")).unwrap();
        let t = Instant::now();
        let doc = vectorize(&bad, &Settings::default()).unwrap();
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let st = doc.shapes.iter().filter(|s| s.stroke.is_some()).count();
        let out = crate::render::render_raster(&doc, Some([255, 255, 255, 255]));
        println!(
            "degraded: {ms:.1} ms, {st} strokes, {} shapes, SSIM vs clean {:.4}",
            doc.shapes.len(),
            crate::metrics::ssim(&src, &out)
        );
        let _ = image::save_buffer(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../.tmp/centerline_degraded.png"
            ),
            &out.to_rgba8(),
            out.w,
            out.h,
            image::ColorType::Rgba8,
        );
    }
}
