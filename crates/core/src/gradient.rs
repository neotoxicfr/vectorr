//! Gradient detection.
//!
//! A palette turns a smooth colour ramp into many flat bands. Here neighbouring regions are
//! merged back when
//! - their shared boundary is *soft* in the source (colours across it differ little: no real
//!   edge there), and
//! - the merged region is still well described by a smooth colour model. Models are fitted by
//!   least squares from additive moments, so testing a merge costs O(1): a plane in OKLab
//!   (`c = a + b·x + c·y`) and an isotropic quadric (`… + d·(x² + y²)`, radial ramps).
//!
//! Merges are done best first. Each merged group then gets its final paint from its pixels:
//! flat colour, linear gradient along the dominant direction, or radial gradient around the
//! centre of the quadric, with colour stops placed by Douglas–Peucker simplification of the
//! colour profile (in gamma sRGB, the space in which SVG/PDF viewers interpolate).

use crate::color::{delta_e, linear_to_oklab, linear_to_srgb_f, oklab_to_linear, srgb_to_linear_f};
use crate::doc::{Paint, Stop};
use crate::palette::Feat;
use crate::segment::{NO_PARTNER, Seg};
use kurbo::Point;
use rayon::prelude::*;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

#[derive(Clone, Debug)]
pub struct GradOpts {
    /// Maximum colour difference across a boundary to call it soft (ΔE).
    pub soft: f32,
    /// Maximum RMS error of a merged region's colour model (ΔE).
    pub tol: f32,
}

/// Result: new region map plus the paint of each region (`None` = keep the palette colour).
pub struct Merged {
    pub region: Vec<u32>,
    pub nreg: usize,
    pub paint: Vec<Option<Paint>>,
    /// Palette colour of each region (meaningful where `paint` is `None`).
    pub label: Vec<u16>,
}

const NB: usize = 4; // basis: 1, x, y, q = x² + y²

#[derive(Clone, Copy, Default)]
struct Mom {
    g: [[f64; NB]; NB],
    v: [[f64; NB]; 3],
    cc: [f64; 3],
}

impl Mom {
    fn add(&mut self, x: f64, y: f64, c: [f32; 3]) {
        let b = [1.0, x, y, x * x + y * y];
        for i in 0..NB {
            for j in 0..NB {
                self.g[i][j] += b[i] * b[j];
            }
            for (k, ck) in c.iter().enumerate() {
                self.v[k][i] += b[i] * *ck as f64;
            }
        }
        for (k, ck) in c.iter().enumerate() {
            self.cc[k] += (*ck as f64) * (*ck as f64);
        }
    }
    fn merge(&self, o: &Mom) -> Mom {
        let mut m = *self;
        for i in 0..NB {
            for j in 0..NB {
                m.g[i][j] += o.g[i][j];
            }
            for k in 0..3 {
                m.v[k][i] += o.v[k][i];
            }
        }
        for k in 0..3 {
            m.cc[k] += o.cc[k];
        }
        m
    }
    fn n(&self) -> f64 {
        self.g[0][0]
    }
    /// RMS error (ΔE) of the best of the plane and quadric models, and the coefficients.
    fn fit(&self, k: usize) -> (f64, [[f64; NB]; 3]) {
        let n = self.n().max(1.0);
        let mut sse = 0.0;
        let mut beta = [[0.0; NB]; 3];
        for ch in 0..3 {
            let b = solve(&self.g, &self.v[ch], k);
            let fit: f64 = (0..k).map(|i| b[i] * self.v[ch][i]).sum();
            sse += (self.cc[ch] - fit).max(0.0);
            beta[ch] = b;
        }
        ((sse / n).sqrt() * 100.0, beta)
    }
    fn best(&self) -> f64 {
        self.fit(3).0.min(self.fit(4).0 * 1.05)
    }
}

/// Solves the leading k×k system (ridge-regularised Gaussian elimination).
fn solve(g: &[[f64; NB]; NB], v: &[f64; NB], k: usize) -> [f64; NB] {
    let mut a = [[0.0; NB + 1]; NB];
    for i in 0..k {
        for j in 0..k {
            a[i][j] = g[i][j];
        }
        a[i][i] += 1e-9 * (1.0 + g[i][i]);
        a[i][NB] = v[i];
    }
    for c in 0..k {
        let p = (c..k)
            .max_by(|&x, &y| a[x][c].abs().total_cmp(&a[y][c].abs()))
            .unwrap_or(c);
        a.swap(c, p);
        let d = a[c][c];
        if d.abs() < 1e-300 {
            continue;
        }
        for r in 0..k {
            if r != c {
                let f = a[r][c] / d;
                for j in c..=NB {
                    a[r][j] -= f * a[c][j];
                }
            }
        }
    }
    let mut out = [0.0; NB];
    for i in 0..k {
        out[i] = if a[i][i].abs() > 1e-300 {
            a[i][NB] / a[i][i]
        } else {
            0.0
        };
    }
    out
}

#[derive(PartialEq)]
struct Cand {
    cost: f64,
    a: u32,
    b: u32,
    va: u32,
    vb: u32,
}
impl Eq for Cand {}
impl Ord for Cand {
    fn cmp(&self, o: &Self) -> Ordering {
        o.cost.total_cmp(&self.cost)
    }
}
impl PartialOrd for Cand {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

/// Merges gradient bands. `f` = premultiplied OKLab features, `seg` = segmentation.
pub fn merge(f: &[Feat], seg: &Seg, o: &GradOpts) -> Merged {
    let (w, h) = (seg.w, seg.h);
    let nreg = seg.regions.len();
    let scale = 1.0 / (w.max(h) as f64);
    let mut mom = vec![Mom::default(); nreg];
    let mut opaque = vec![true; nreg];
    let mut blended = vec![0u32; nreg];
    for (i, &r) in seg.region.iter().enumerate() {
        let p = &f[i];
        if p[3] < 0.99 {
            opaque[r as usize] = false;
        }
        // Blended edge pixels would read as a ramp towards the neighbour: left out.
        if seg.partner[i] != NO_PARTNER {
            blended[r as usize] += 1;
            continue;
        }
        let (x, y) = (
            ((i % w) as f64 + 0.5) * scale,
            ((i / w) as f64 + 0.5) * scale,
        );
        mom[r as usize].add(x, y, [p[0], p[1], p[2]]);
    }
    // Boundary softness: sum of ΔE across boundary pixel pairs, and their count.
    let mut adj: Vec<HashMap<u32, (f64, f64)>> = vec![HashMap::new(); nreg];
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            for (j, ok) in [(i + 1, x + 1 < w), (i + w, y + 1 < h)] {
                if ok && seg.region[i] != seg.region[j] {
                    let (a, b) = (seg.region[i], seg.region[j]);
                    let d =
                        delta_e([f[i][0], f[i][1], f[i][2]], [f[j][0], f[j][1], f[j][2]]) as f64;
                    let e = adj[a as usize].entry(b).or_default();
                    e.0 += d;
                    e.1 += 1.0;
                    let e = adj[b as usize].entry(a).or_default();
                    e.0 += d;
                    e.1 += 1.0;
                }
            }
        }
    }
    let mut parent: Vec<u32> = (0..nreg as u32).collect();
    let mut ver = vec![0u32; nreg];
    let mut heap = BinaryHeap::new();
    let soft = o.soft as f64;
    let push = |heap: &mut BinaryHeap<Cand>,
                a: u32,
                b: u32,
                mom: &[Mom],
                adj: &[HashMap<u32, (f64, f64)>],
                ver: &[u32]| {
        let Some(&(s, n)) = adj[a as usize].get(&b) else {
            return;
        };
        if n <= 0.0 || s / n > soft {
            return;
        }
        let cost = mom[a as usize].merge(&mom[b as usize]).best();
        heap.push(Cand {
            cost,
            a,
            b,
            va: ver[a as usize],
            vb: ver[b as usize],
        });
    };
    for a in 0..nreg as u32 {
        if !opaque[a as usize] {
            continue;
        }
        let ns: Vec<u32> = adj[a as usize]
            .keys()
            .copied()
            .filter(|&b| b > a && opaque[b as usize])
            .collect();
        for b in ns {
            push(&mut heap, a, b, &mom, &adj, &ver);
        }
    }
    let tol = o.tol as f64;
    while let Some(c) = heap.pop() {
        if c.cost > tol {
            break;
        }
        if parent[c.a as usize] != c.a
            || parent[c.b as usize] != c.b
            || ver[c.a as usize] != c.va
            || ver[c.b as usize] != c.vb
        {
            continue;
        }
        // Merge b into a.
        let (a, b) = (c.a as usize, c.b as usize);
        parent[b] = c.a;
        mom[a] = mom[a].merge(&mom[b]);
        ver[a] += 1;
        let badj = std::mem::take(&mut adj[b]);
        adj[a].remove(&c.b);
        for (n, (s, k)) in badj {
            if n == c.a {
                continue;
            }
            adj[n as usize].remove(&c.b);
            let e = adj[a].entry(n).or_default();
            e.0 += s;
            e.1 += k;
            let e = adj[n as usize].entry(c.a).or_default();
            e.0 += s;
            e.1 += k;
        }
        let ns: Vec<u32> = adj[a]
            .keys()
            .copied()
            .filter(|&n| opaque[n as usize] && parent[n as usize] == n)
            .collect();
        for n in ns {
            push(&mut heap, c.a, n, &mom, &adj, &ver);
        }
    }
    // Compact group ids.
    let find = |mut r: u32| {
        while parent[r as usize] != r {
            r = parent[r as usize];
        }
        r
    };
    let mut id = vec![u32::MAX; nreg];
    let mut next = 0u32;
    let mut members = vec![0u32; nreg];
    for r in 0..nreg as u32 {
        let g = find(r);
        members[g as usize] += 1;
        if id[g as usize] == u32::MAX {
            id[g as usize] = next;
            next += 1;
        }
    }
    let region: Vec<u32> = seg.region.iter().map(|&r| id[find(r) as usize]).collect();
    let n = next as usize;
    // Pixels of the groups that need a paint (merged groups, or single regions with a clear ramp).
    let mut needs = vec![false; n];
    for r in 0..nreg as u32 {
        let g = find(r);
        let m = &mom[r as usize];
        if g == r
            && opaque[r as usize]
            && m.n() >= 16.0
            && (members[r as usize] > 1 || m.fit(1).0 > tol)
        {
            needs[id[r as usize] as usize] = true;
        }
    }
    let mut pix: Vec<Vec<u32>> = vec![Vec::new(); n];
    for (i, &g) in region.iter().enumerate() {
        if needs[g as usize] && seg.partner[i] == NO_PARTNER {
            pix[g as usize].push(i as u32);
        }
    }
    // Each group's paint is independent: fitted in parallel (most of the time on photos).
    let jobs: Vec<(usize, usize)> = (0..nreg as u32)
        .filter(|&r| find(r) == r && needs[id[r as usize] as usize])
        .map(|r| (id[r as usize] as usize, r as usize))
        .collect();
    let fitted: Vec<(usize, Paint)> = jobs
        .par_iter()
        .map(|&(gi, r)| (gi, fit_paint(f, w, &pix[gi], &mom[r], scale, o.tol as f64)))
        .collect();
    let mut paint = vec![None; n];
    for (gi, p) in fitted {
        paint[gi] = Some(p);
    }
    // Second pass: neighbouring ramps that share their geometry are one ramp with several stops,
    // cut in two because the merge model (plane or quadric) cannot follow a change of slope.
    // Their union is refitted along the common geometry and kept if still within tolerance.
    let mut pairs = Vec::new();
    for r in 0..nreg as u32 {
        if find(r) != r {
            continue;
        }
        for (&nb, &(s, k)) in &adj[r as usize] {
            if nb > r && k > 0.0 && s / k <= soft && find(nb) == nb {
                pairs.push((id[r as usize], id[nb as usize]));
            }
        }
    }
    let mut gp: Vec<u32> = (0..n as u32).collect();
    let root = |gp: &[u32], mut g: u32| {
        while gp[g as usize] != g {
            g = gp[g as usize];
        }
        g as usize
    };
    let mut changed = true;
    while changed {
        changed = false;
        for &(a, b) in &pairs {
            let (a, b) = (root(&gp, a), root(&gp, b));
            if a == b {
                continue;
            }
            let (na, nb) = (pix[a].len() as f64, pix[b].len() as f64);
            let mut all = pix[a].clone();
            all.extend_from_slice(&pix[b]);
            let fit = match (&paint[a], &paint[b]) {
                (Some(Paint::Radial { c: ca, .. }), Some(Paint::Radial { c: cb, .. }))
                    if ca.distance(*cb) < 3.0 =>
                {
                    let c = (ca.to_vec2() * na + cb.to_vec2() * nb) / (na + nb);
                    radial_paint(f, w, &all, c.x, c.y, tol)
                }
                (
                    Some(Paint::Linear { p0: a0, p1: a1, .. }),
                    Some(Paint::Linear { p0: b0, p1: b1, .. }),
                ) => {
                    let (da, mut db) = ((*a1 - *a0).normalize(), (*b1 - *b0).normalize());
                    if da.dot(db) < 0.0 {
                        db = -db;
                    }
                    let d = (da * na + db * nb).normalize();
                    (da.cross(db).abs() < 2f64.to_radians().sin() && d.is_finite())
                        .then(|| linear_paint(f, w, &all, d.x, d.y, tol))
                }
                _ => None,
            };
            if let Some((err, p)) = fit
                && err <= tol
            {
                gp[b] = a as u32;
                pix[a] = all;
                pix[b] = Vec::new();
                paint[a] = Some(p);
                paint[b] = None;
                changed = true;
            }
        }
    }
    let mut region: Vec<u32> = region.iter().map(|&g| root(&gp, g) as u32).collect();
    // Specks on the edge of a ramp: blended edge pixels whose colour (ramp colour mixed with the
    // neighbour) matches no palette colour pair, left as tiny regions that jag the outline.
    // Each of their pixels goes to the touching group of closest colour, from the outside in.
    let is_ramp =
        |p: &Option<Paint>| matches!(p, Some(Paint::Linear { .. } | Paint::Radial { .. }));
    let mut speck = vec![false; n];
    for r in 0..nreg as u32 {
        let (ri, area) = (r as usize, seg.regions[r as usize].area);
        if find(r) == r
            && members[ri] == 1
            && area <= 16
            && blended[ri] * 2 >= area
            && root(&gp, id[ri]) == id[ri] as usize
            && paint[id[ri] as usize].is_none()
            && adj[ri]
                .keys()
                .any(|&k| is_ramp(&paint[root(&gp, id[k as usize])]))
        {
            speck[id[ri] as usize] = true;
        }
    }
    let mut todo: Vec<usize> = (0..w * h).filter(|&i| speck[region[i] as usize]).collect();
    while !todo.is_empty() {
        let mut set = Vec::new();
        todo.retain(|&i| {
            let (x, y) = (i % w, i / w);
            let mut best = (f32::MAX, u32::MAX);
            for (j, ok) in [
                (i.wrapping_sub(1), x > 0),
                (i + 1, x + 1 < w),
                (i.wrapping_sub(w), y > 0),
                (i + w, y + 1 < h),
            ] {
                if ok && !speck[region[j] as usize] {
                    let d = delta_e(lab_of(&f[i]), lab_of(&f[j]));
                    if d < best.0 {
                        best = (d, region[j]);
                    }
                }
            }
            if best.1 == u32::MAX {
                return true;
            }
            set.push((i, best.1));
            false
        });
        if set.is_empty() {
            break; // isolated specks: left as they are
        }
        for (i, g) in set {
            region[i] = g;
        }
    }
    // Compact the surviving groups.
    let mut used = vec![false; n];
    for &g in &region {
        used[g as usize] = true;
    }
    let mut nid = vec![u32::MAX; n];
    let mut npaint = Vec::new();
    let mut label = Vec::new();
    let mut first = vec![u32::MAX; n];
    for r in 0..nreg as u32 {
        let g = id[find(r) as usize] as usize;
        if first[g] == u32::MAX {
            first[g] = r;
        }
    }
    for g in 0..n {
        if used[g] {
            nid[g] = npaint.len() as u32;
            npaint.push(paint[g].take());
            label.push(seg.regions[first[g] as usize].label);
        }
    }
    let region = region.iter().map(|&g| nid[g as usize]).collect();
    Merged {
        region,
        nreg: npaint.len(),
        paint: npaint,
        label,
    }
}

/// Colour (OKLab) of a ramp paint at pixel position (x, y).
fn eval(p: &Paint, x: f64, y: f64) -> Option<[f32; 3]> {
    let (t, stops) = match p {
        Paint::Linear { p0, p1, stops } => {
            let d = *p1 - *p0;
            (
                (Point::new(x, y) - *p0).dot(d) / d.hypot2().max(1e-12),
                stops,
            )
        }
        Paint::Radial { c, r, stops } => (Point::new(x, y).distance(*c) / r.max(1e-12), stops),
        Paint::Solid(_) => return None,
    };
    let t = t.clamp(0.0, 1.0) as f32;
    let k = stops
        .partition_point(|s| s.offset <= t)
        .clamp(1, stops.len().max(2) - 1);
    let (a, b) = (stops.get(k - 1)?, stops.get(k)?);
    let u = ((t - a.offset) / (b.offset - a.offset).max(1e-6)).clamp(0.0, 1.0);
    let g = [0, 1, 2]
        .map(|c| (a.color[c] as f32 + (b.color[c] as f32 - a.color[c] as f32) * u) / 255.0);
    Some(gamma_to_lab(g))
}

/// Anti-aliased edges between a ramp and a flat colour: the segmentation explains an edge pixel
/// as a mix of two *palette* colours, but the ramp colour there is usually not one of them (JPEG
/// noise makes it worse), so the edge falls back to the pixel staircase. Each pixel along such an
/// edge is projected on the segment between the flat colour and the local ramp colour, which
/// gives its coverage back.
pub fn ramp_edges(
    f: &[Feat],
    seg: &mut Seg,
    region: &[u32],
    paint: &[Option<Paint>],
    label: &[u16],
    pal: &[Feat],
    tau: f32,
) {
    let (w, h) = (seg.w, seg.h);
    let is_ramp = |r: u32| {
        matches!(
            paint[r as usize],
            Some(Paint::Linear { .. } | Paint::Radial { .. })
        )
    };
    let flat = |r: u32| paint[r as usize].is_none();
    let max_res = (2.0 * tau).max(0.02);
    // Specks handed to a flat group keep their old palette label: align them.
    for (i, &r) in region.iter().enumerate() {
        if flat(r) {
            seg.label[i] = label[r as usize];
        }
    }
    let mut upd = Vec::new();
    for i in 0..w * h {
        let (x, y) = (i % w, i / w);
        let ri = region[i];
        for (j, ok) in [
            (i.wrapping_sub(1), x > 0),
            (i + 1, x + 1 < w),
            (i.wrapping_sub(w), y > 0),
            (i + w, y + 1 < h),
        ] {
            if !ok {
                continue;
            }
            let rj = region[j];
            // (ramp group, flat group, flat label) on the two sides of this pixel's edge.
            let (ramp, flat_lab, ramp_side) = if is_ramp(ri) && flat(rj) {
                (ri, label[rj as usize], true)
            } else if flat(ri) && is_ramp(rj) {
                (rj, label[ri as usize], false)
            } else {
                continue;
            };
            let Some(c) = paint[ramp as usize]
                .as_ref()
                .and_then(|p| eval(p, x as f64 + 0.5, y as f64 + 0.5))
            else {
                continue;
            };
            let p = &pal[flat_lab as usize];
            let (pf, v) = ([p[0], p[1], p[2]], lab_of(&f[i]));
            let d = [0, 1, 2].map(|k| c[k] - pf[k]);
            let dd: f32 = d.iter().map(|x| x * x).sum();
            if dd < (3.0 * max_res) * (3.0 * max_res) {
                continue; // the two colours are too close to tell a mix
            }
            let a =
                ([0, 1, 2].map(|k| (v[k] - pf[k]) * d[k]).iter().sum::<f32>() / dd).clamp(0.0, 1.0);
            let res: f32 = [0, 1, 2]
                .map(|k| v[k] - pf[k] - a * d[k])
                .iter()
                .map(|x| x * x)
                .sum::<f32>()
                .sqrt();
            if res > max_res {
                continue;
            }
            // Coverage of this pixel's own side, the partner is the other side's label.
            let (own, partner) = if ramp_side {
                (a, flat_lab)
            } else {
                (1.0 - a, seg.label[j])
            };
            upd.push((i, own, partner));
            break;
        }
    }
    for (i, own, partner) in upd {
        if own >= 0.97 {
            seg.own[i] = 1.0;
            seg.partner[i] = NO_PARTNER;
        } else {
            seg.own[i] = own.max(0.03);
            seg.partner[i] = partner;
        }
    }
}

fn lab_of(p: &Feat) -> [f32; 3] {
    [p[0], p[1], p[2]]
}

fn lab_to_gamma(l: [f32; 3]) -> [f32; 3] {
    oklab_to_linear(l).map(linear_to_srgb_f)
}

fn gamma_to_lab(g: [f32; 3]) -> [f32; 3] {
    linear_to_oklab(g.map(srgb_to_linear_f))
}

fn to_rgba(g: [f32; 3]) -> [u8; 4] {
    let c = g.map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
    [c[0], c[1], c[2], 255]
}

/// Profile of colour along `t` (bins of gamma sRGB means) simplified into stops.
fn stops_along(f: &[Feat], pix: &[u32], t: &[f64], tol: f64) -> (f64, f64, Vec<Stop>, f64) {
    let (mut t0, mut t1) = (f64::MAX, f64::MIN);
    for &v in t {
        t0 = t0.min(v);
        t1 = t1.max(v);
    }
    let span = (t1 - t0).max(1e-9);
    const BINS: usize = 32;
    let mut acc = vec![([0f64; 3], 0f64); BINS];
    for (k, &i) in pix.iter().enumerate() {
        let b = (((t[k] - t0) / span) * BINS as f64).min(BINS as f64 - 1.0) as usize;
        let g = lab_to_gamma(lab_of(&f[i as usize]));
        for c in 0..3 {
            acc[b].0[c] += g[c] as f64;
        }
        acc[b].1 += 1.0;
    }
    let pts: Vec<(f64, [f32; 3])> = acc
        .iter()
        .enumerate()
        .filter(|(_, a)| a.1 > 0.0)
        .map(|(b, a)| {
            (
                (b as f64 + 0.5) / BINS as f64,
                a.0.map(|v| (v / a.1) as f32),
            )
        })
        .collect();
    let interp = |sel: &[usize], x: f64| -> [f32; 3] {
        let k = sel
            .partition_point(|&s| pts[s].0 <= x)
            .clamp(1, sel.len() - 1);
        let (a, b) = (&pts[sel[k - 1]], &pts[sel[k]]);
        let u = ((x - a.0) / (b.0 - a.0).max(1e-12)).clamp(0.0, 1.0) as f32;
        [0, 1, 2].map(|c| a.1[c] + (b.1[c] - a.1[c]) * u)
    };
    let mut sel = vec![0, pts.len() - 1];
    if pts.len() > 2 {
        for _ in 0..6 {
            let mut worst = (0.0, 0usize);
            for (k, p) in pts.iter().enumerate() {
                if sel.contains(&k) {
                    continue;
                }
                let e = delta_e(gamma_to_lab(p.1), gamma_to_lab(interp(&sel, p.0))) as f64;
                if e > worst.0 {
                    worst = (e, k);
                }
            }
            if worst.0 <= tol * 0.5 {
                break;
            }
            sel.push(worst.1);
            sel.sort_unstable();
        }
    }
    // Stops at the bin centres; the ends are extended to 0 and 1.
    let mut stops: Vec<Stop> = sel
        .iter()
        .map(|&k| Stop {
            offset: pts[k].0 as f32,
            color: to_rgba(pts[k].1),
        })
        .collect();
    if let Some(s) = stops.first_mut() {
        s.offset = 0.0;
    }
    if let Some(s) = stops.last_mut() {
        s.offset = 1.0;
    }
    // RMS error over the pixels.
    let mut se = 0.0;
    for (k, &i) in pix.iter().enumerate() {
        let x = (t[k] - t0) / span;
        let e = delta_e(lab_of(&f[i as usize]), gamma_to_lab(interp(&sel, x))) as f64;
        se += e * e;
    }
    (t0, t1, stops, (se / pix.len().max(1) as f64).sqrt())
}

fn pos(w: usize, i: u32) -> (f64, f64) {
    ((i as usize % w) as f64 + 0.5, (i as usize / w) as f64 + 0.5)
}

/// Linear gradient along the unit direction (dx, dy): RMS error and paint.
fn linear_paint(f: &[Feat], w: usize, pix: &[u32], dx: f64, dy: f64, tol: f64) -> (f64, Paint) {
    let t: Vec<f64> = pix
        .iter()
        .map(|&i| {
            let (x, y) = pos(w, i);
            x * dx + y * dy
        })
        .collect();
    let (t0, t1, stops, err) = stops_along(f, pix, &t, tol);
    (
        err,
        Paint::Linear {
            p0: Point::new(dx * t0, dy * t0),
            p1: Point::new(dx * t1, dy * t1),
            stops,
        },
    )
}

/// Radial gradient around (cx, cy): RMS error and paint.
fn radial_paint(
    f: &[Feat],
    w: usize,
    pix: &[u32],
    cx: f64,
    cy: f64,
    tol: f64,
) -> Option<(f64, Paint)> {
    if !cx.is_finite() || !cy.is_finite() {
        return None;
    }
    let r: Vec<f64> = pix
        .iter()
        .map(|&i| {
            let (x, y) = pos(w, i);
            ((x - cx).powi(2) + (y - cy).powi(2)).sqrt()
        })
        .collect();
    let (r0, r1, mut stops, err) = stops_along(f, pix, &r, tol);
    if r1 <= 0.0 {
        return None;
    }
    // Stops were placed on [r0, r1]; remap offsets to [0, r1] from the centre.
    for s in &mut stops {
        s.offset = ((r0 + s.offset as f64 * (r1 - r0)) / r1) as f32;
    }
    if r0 > 0.0
        && let Some(first) = stops.first().copied()
    {
        stops.insert(
            0,
            Stop {
                offset: 0.0,
                color: first.color,
            },
        );
    }
    Some((
        err,
        Paint::Radial {
            c: Point::new(cx, cy),
            r: r1,
            stops,
        },
    ))
}

fn fit_paint(f: &[Feat], w: usize, pix: &[u32], m: &Mom, scale: f64, tol: f64) -> Paint {
    // Flat colour.
    let (flat_err, beta1) = m.fit(1);
    let mean = [beta1[0][0] as f32, beta1[1][0] as f32, beta1[2][0] as f32];
    let solid = Paint::Solid(to_rgba(lab_to_gamma(mean)));
    if flat_err <= tol * 0.5 || pix.len() < 16 {
        return solid;
    }
    // Linear: dominant direction of the plane coefficients.
    let (_, b3) = m.fit(3);
    let (mut sxx, mut sxy, mut syy) = (0.0, 0.0, 0.0);
    for b in &b3 {
        sxx += b[1] * b[1];
        sxy += b[1] * b[2];
        syy += b[2] * b[2];
    }
    let ang = 0.5 * (2.0 * sxy).atan2(sxx - syy);
    let mut best = linear_paint(f, w, pix, ang.cos(), ang.sin(), tol);
    // Radial: centre of the isotropic quadric fitted on lightness.
    let (_, b4) = m.fit(4);
    let l = &b4[0];
    if l[3].abs() > 1e-9 {
        let (cx, cy) = (-l[1] / (2.0 * l[3]) / scale, -l[2] / (2.0 * l[3]) / scale);
        if let Some(r) = radial_paint(f, w, pix, cx, cy, tol)
            && r.0 < best.0 * 0.9
        {
            best = r;
        }
    }
    // A ramp must clearly beat the flat colour: compression noise alone gives a tiny gain.
    if best.0 < flat_err * 0.8 {
        best.1
    } else {
        solid
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::{PaletteOpts, estimate, purity};
    use crate::segment::{SegOpts, segment};

    #[test]
    fn linear_ramp_becomes_one_gradient() {
        let (w, h) = (120usize, 40usize);
        let f: Vec<Feat> = (0..w * h)
            .map(|i| {
                let t = (i % w) as f32 / (w - 1) as f32;
                let l = srgb8(lerp3([20.0, 40.0, 160.0], [240.0, 210.0, 90.0], t));
                [l[0], l[1], l[2], 1.0]
            })
            .collect();
        let p = purity(&f, w, h);
        let pal = estimate(
            &f,
            &p.pure,
            &PaletteOpts {
                min_sep: 0.085,
                min_support: 20.0,
                max_colors: 256,
            },
        );
        assert!(
            pal.len() > 3,
            "ramp should give several bands, got {}",
            pal.len()
        );
        let seg = segment(
            &f,
            w,
            h,
            &pal,
            &SegOpts {
                lambda: 1.0,
                tau: p.tau,
                min_area: 20,
            },
        );
        let m = merge(
            &f,
            &seg,
            &GradOpts {
                soft: 3.0,
                tol: 2.5,
            },
        );
        assert_eq!(m.nreg, 1);
        assert!(
            matches!(m.paint[0], Some(Paint::Linear { .. })),
            "{:?}",
            m.paint[0]
        );
    }

    #[test]
    fn radial_with_a_slope_break_is_one_gradient() {
        // Three stops (slope break at 0.6): the quadric merge alone cuts it in two rings.
        let (w, h) = (160usize, 160usize);
        let f: Vec<Feat> = (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) as f32 - 70.0, (i / w) as f32 - 75.0);
                let t = ((x * x + y * y).sqrt() / 110.0).min(1.0);
                let c = if t < 0.6 {
                    lerp3([254.0, 229.0, 211.0], [232.0, 115.0, 86.0], t / 0.6)
                } else {
                    lerp3([232.0, 115.0, 86.0], [89.0, 24.0, 152.0], (t - 0.6) / 0.4)
                };
                let l = srgb8(c);
                [l[0], l[1], l[2], 1.0]
            })
            .collect();
        let p = purity(&f, w, h);
        let pal = estimate(
            &f,
            &p.pure,
            &PaletteOpts {
                min_sep: 0.085,
                min_support: 20.0,
                max_colors: 256,
            },
        );
        let seg = segment(
            &f,
            w,
            h,
            &pal,
            &SegOpts {
                lambda: 1.0,
                tau: p.tau,
                min_area: 20,
            },
        );
        let m = merge(
            &f,
            &seg,
            &GradOpts {
                soft: 3.0,
                tol: 2.5,
            },
        );
        assert_eq!(m.nreg, 1, "{:?}", m.paint);
        assert!(
            matches!(m.paint[0], Some(Paint::Radial { .. })),
            "{:?}",
            m.paint[0]
        );
    }

    #[test]
    fn real_edge_is_not_merged() {
        let (w, h) = (60usize, 20usize);
        let a = srgb8([200.0, 30.0, 40.0]);
        let b = srgb8([30.0, 60.0, 180.0]);
        let f: Vec<Feat> = (0..w * h)
            .map(|i| {
                let c = if i % w < 30 { a } else { b };
                [c[0], c[1], c[2], 1.0]
            })
            .collect();
        let p = purity(&f, w, h);
        let pal = estimate(
            &f,
            &p.pure,
            &PaletteOpts {
                min_sep: 0.085,
                min_support: 20.0,
                max_colors: 256,
            },
        );
        let seg = segment(
            &f,
            w,
            h,
            &pal,
            &SegOpts {
                lambda: 1.0,
                tau: p.tau,
                min_area: 20,
            },
        );
        let m = merge(
            &f,
            &seg,
            &GradOpts {
                soft: 3.0,
                tol: 2.5,
            },
        );
        assert_eq!(m.nreg, 2);
    }

    fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
        [0, 1, 2].map(|k| a[k] + (b[k] - a[k]) * t)
    }
    fn srgb8(c: [f32; 3]) -> [f32; 3] {
        crate::color::srgb8_to_oklab(c.map(|v| v.round() as u8))
    }
}
