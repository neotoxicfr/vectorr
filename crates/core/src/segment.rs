//! Segmentation: every pixel gets a palette label, then connected regions are formed.
//!
//! - Edge pixels that are a blend `α·A + (1−α)·B` of two nearby colours are recognised as
//!   such (`own` = coverage of their label, `partner` = the other colour); the tracer uses
//!   this to place boundaries with sub-pixel accuracy.
//! - A contrast-sensitive Potts smoothing (iterated conditional modes on the boundary band,
//!   red/black parallel sweeps) removes isolated noise.
//! - Regions are 4-connected; at a 2×2 "saddle" (A B / B A) the locally rarer colour is joined
//!   diagonally so thin diagonal lines stay in one piece. The decision is kept per lattice
//!   corner in `diag` for the tracer.
//! - Regions smaller than `min_area` are merged into their most similar neighbour, except thin,
//!   high-contrast ones (lines, text strokes).

use crate::palette::{Feat, fdist2, nearest};
use crate::tune::tune;
use rayon::prelude::*;
use std::collections::HashMap;

pub const NO_PARTNER: u16 = u16::MAX;

#[derive(Clone, Debug)]
pub struct RegionInfo {
    pub label: u16,
    pub area: u32,
}

/// Result of the segmentation.
#[derive(Clone, Debug)]
pub struct Seg {
    pub w: usize,
    pub h: usize,
    /// Palette index of each pixel.
    pub label: Vec<u16>,
    /// Region of each pixel (0..regions.len()).
    pub region: Vec<u32>,
    /// Coverage of the pixel's own colour (1 = pure).
    pub own: Vec<f32>,
    /// Colour the pixel is blended with, or [`NO_PARTNER`].
    pub partner: Vec<u16>,
    /// Per lattice corner ((w+1)×(h+1)): 0 = no saddle, 1 = "\" pair joined, 2 = "/" pair joined.
    pub diag: Vec<u8>,
    pub regions: Vec<RegionInfo>,
}

#[derive(Clone, Debug)]
pub struct SegOpts {
    /// Potts smoothing strength (0 = none).
    pub lambda: f32,
    /// Noise scale (OKLab units), from [`crate::palette::purity`].
    pub tau: f32,
    /// Regions smaller than this many pixels are merged.
    pub min_area: u32,
}

/// Labels pixels and detects blended edge pixels.
fn initial_labels(
    f: &[Feat],
    w: usize,
    h: usize,
    pal: &[Feat],
    tau: f32,
) -> (Vec<u16>, Vec<f32>, Vec<u16>) {
    let near: Vec<(u16, f32)> = f
        .par_iter()
        .map(|v| {
            let (i, d) = nearest(pal, v);
            (i as u16, d)
        })
        .collect();
    let tau2 = tau * tau;
    let sharp2 = (tune("seg.sharp", 2.0) as f32 * tau).max(0.1).powi(2);
    let pure2 = tau2 * tune("seg.pure", 1.0) as f32;
    let weak = tune("seg.weak_pair", 3.0) as f32;
    let accept = tune("seg.accept", 0.5) as f32;
    let own_max = tune("seg.own_max", 0.97) as f32;
    let sharp_pen = tune("seg.sharp_pen", 3.0) as f32;
    let res: Vec<(u16, f32, u16)> = (0..f.len())
        .into_par_iter()
        .map(|i| {
            let (lab, d1) = near[i];
            if d1 < tau2 * 0.25 {
                return (lab, 1.0, NO_PARTNER);
            }
            let (x, y) = (i % w, i / w);
            // Candidate colours, and whether some pixel of the window is that colour within
            // the noise (a colour only reached by other blended pixels is weakly supported:
            // JPEG drops the chroma of edge pixels, which then look like a blend with any
            // colour of similar lightness).
            let mut cand = [u16::MAX; 9];
            let mut pure = [false; 9];
            let mut n = 0;
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let (xx, yy) = (x as i32 + dx, y as i32 + dy);
                    if xx < 0 || yy < 0 || xx >= w as i32 || yy >= h as i32 {
                        continue;
                    }
                    let (l, d) = near[yy as usize * w + xx as usize];
                    let k = cand[..n].iter().position(|&c| c == l).unwrap_or_else(|| {
                        cand[n] = l;
                        n += 1;
                        n - 1
                    });
                    pure[k] |= d < pure2;
                }
            }
            let v = &f[i];
            let mut best = (d1, lab, 1.0f32, NO_PARTNER);
            // `penalty` > 1 makes a pair harder to accept (residual counted larger).
            let mut try_pair = |la: u16, lb: u16, penalty: f32| {
                let (ca, cb) = (&pal[la as usize], &pal[lb as usize]);
                let ab: Feat = std::array::from_fn(|k| ca[k] - cb[k]);
                let l2: f32 = ab.iter().map(|t| t * t).sum();
                if l2 <= 1e-12 {
                    return;
                }
                let t = ((0..4).map(|k| (v[k] - cb[k]) * ab[k]).sum::<f32>() / l2).clamp(0.0, 1.0);
                let m: Feat = std::array::from_fn(|k| cb[k] + t * ab[k]);
                let r = fdist2(v, &m) * penalty;
                if r < best.0 {
                    best = if t >= 0.5 {
                        (r, la, t, lb)
                    } else {
                        (r, lb, 1.0 - t, la)
                    };
                }
            };
            for a in 0..n {
                for b in a + 1..n {
                    try_pair(
                        cand[a],
                        cand[b],
                        if pure[a] && pure[b] { 1.0 } else { weak },
                    );
                }
            }
            // A faint thin line may have no pixel nearest to its own colour within the 3×3
            // window: try every other palette colour as partner, with a stricter fit. Only on
            // a sharp local edge; inside a smooth ramp any colour looks like a blend of two bands.
            let sharp = (0..9).any(|k| {
                let (xx, yy) = (x as i32 + k % 3 - 1, y as i32 + k / 3 - 1);
                xx >= 0
                    && yy >= 0
                    && xx < w as i32
                    && yy < h as i32
                    && fdist2(v, &f[yy as usize * w + xx as usize]) > sharp2
            });
            if sharp {
                for k in 0..pal.len() as u16 {
                    if !cand[..n].contains(&k) {
                        try_pair(lab, k, sharp_pen);
                    }
                }
            }
            // Accept a blend only if it explains the pixel clearly better than one colour.
            if best.3 != NO_PARTNER && best.0 < d1 * accept && best.2 < own_max {
                (best.1, best.2, best.3)
            } else {
                (lab, 1.0, NO_PARTNER)
            }
        })
        .collect();
    let mut label = Vec::with_capacity(f.len());
    let mut own = Vec::with_capacity(f.len());
    let mut partner = Vec::with_capacity(f.len());
    for (l, o, p) in res {
        label.push(l);
        own.push(o);
        partner.push(p);
    }
    (label, own, partner)
}

/// Contrast-sensitive Potts smoothing by iterated conditional modes on the boundary band.
#[expect(
    clippy::too_many_arguments,
    reason = "per-pixel buffers are updated in place"
)]
fn smooth(
    f: &[Feat],
    w: usize,
    h: usize,
    pal: &[Feat],
    o: &SegOpts,
    label: &mut [u16],
    own: &mut [f32],
    partner: &mut [u16],
) {
    if o.lambda <= 0.0 || pal.len() < 2 {
        return;
    }
    let s2 = (o.tau * 0.5).max(0.01).powi(2);
    let data = |i: usize, l: u16, label: &[u16], own: &[f32], partner: &[u16]| -> f32 {
        if partner[i] != NO_PARTNER && (l == label[i] || l == partner[i]) {
            // Both colours of a blend explain the pixel; mild preference for the larger share.
            let share = if l == label[i] { own[i] } else { 1.0 - own[i] };
            return (1.0 - share) * 0.5;
        }
        (fdist2(&f[i], &pal[l as usize]) / s2).min(400.0)
    };
    for _sweep in 0..4 {
        let mut changed = 0usize;
        for parity in 0..2 {
            let snapshot = label.to_vec();
            let updates: Vec<(usize, u16)> = (0..w * h)
                .into_par_iter()
                .filter(|&i| ((i % w) + (i / w)) % 2 == parity)
                .filter_map(|i| {
                    let (x, y) = (i % w, i / w);
                    // Interior pixels (all 8 neighbours alike) cannot change: skip them early.
                    let (x0, x1) = (x.saturating_sub(1), (x + 1).min(w - 1));
                    let (y0, y1) = (y.saturating_sub(1), (y + 1).min(h - 1));
                    let li = snapshot[i];
                    if (y0..=y1)
                        .all(|yy| snapshot[yy * w + x0..=yy * w + x1].iter().all(|&l| l == li))
                    {
                        return None;
                    }
                    let mut nb = [(0usize, 0f32); 8];
                    let mut n = 0;
                    for (dx, dy, wt) in [
                        (-1i32, 0i32, 1.0f32),
                        (1, 0, 1.0),
                        (0, -1, 1.0),
                        (0, 1, 1.0),
                        (-1, -1, 0.7),
                        (1, -1, 0.7),
                        (-1, 1, 0.7),
                        (1, 1, 0.7),
                    ] {
                        let (xx, yy) = (x as i32 + dx, y as i32 + dy);
                        if xx < 0 || yy < 0 || xx >= w as i32 || yy >= h as i32 {
                            continue;
                        }
                        let j = yy as usize * w + xx as usize;
                        let c = (-fdist2(&f[i], &f[j]) / (2.0 * o.tau * o.tau)).exp();
                        nb[n] = (j, wt * (0.3 + 0.7 * c));
                        n += 1;
                    }
                    let cost = |l: u16| -> f32 {
                        let mut e = data(i, l, &snapshot, own, partner);
                        for &(j, wt) in &nb[..n] {
                            if snapshot[j] != l {
                                e += o.lambda * wt;
                            }
                        }
                        e
                    };
                    let cur = snapshot[i];
                    let mut best = (cost(cur), cur);
                    for &(j, _) in &nb[..n] {
                        let l = snapshot[j];
                        if l != best.1 {
                            let c = cost(l);
                            if c + 1e-6 < best.0 {
                                best = (c, l);
                            }
                        }
                    }
                    (best.1 != cur).then_some((i, best.1))
                })
                .collect();
            changed += updates.len();
            for (i, l) in updates {
                if l == partner[i] {
                    partner[i] = label[i];
                    own[i] = 1.0 - own[i];
                } else {
                    partner[i] = NO_PARTNER;
                    own[i] = 1.0;
                }
                label[i] = l;
            }
        }
        if changed == 0 {
            break;
        }
    }
}

/// Thin features: a blended pixel whose share of its partner colour P is a local maximum
/// across some direction (a "ridge" of P) and that has no P neighbour along that direction is
/// given to P. Lines thinner than a pixel otherwise vanish, since no pixel is mostly P.
fn rescue_ridges(
    w: usize,
    h: usize,
    pal: &[Feat],
    label: &mut [u16],
    own: &mut [f32],
    partner: &mut [u16],
) {
    let cov = |j: usize, p: u16, label: &[u16], own: &[f32], partner: &[u16]| -> f32 {
        if label[j] == p {
            own[j]
        } else if partner[j] == p {
            1.0 - own[j]
        } else {
            0.0
        }
    };
    let updates: Vec<usize> = (0..w * h)
        .into_par_iter()
        .filter(|&i| {
            let p = partner[i];
            // Only strong contrasts: neighbouring bands of a gradient are blends too.
            if p == NO_PARTNER
                || 1.0 - own[i] < 0.2
                || fdist2(&pal[p as usize], &pal[label[i] as usize]) < 0.25 * 0.25
            {
                return false;
            }
            let l = label[i];
            let pure_l = |j: usize| label[j] == l && partner[j] == NO_PARTNER;
            let c = 1.0 - own[i];
            let (x, y) = ((i % w) as i32, (i / w) as i32);
            let at = |dx: i32, dy: i32| -> Option<usize> {
                let (xx, yy) = (x + dx, y + dy);
                (xx >= 0 && yy >= 0 && xx < w as i32 && yy < h as i32)
                    .then(|| yy as usize * w + xx as usize)
            };
            [(1, 0), (0, 1), (1, 1), (1, -1)].iter().any(|&(dx, dy)| {
                let (Some(a), Some(b)) = (at(-dx, -dy), at(dx, dy)) else {
                    return false;
                };
                if label[a] == p || label[b] == p || !(pure_l(a) || pure_l(b)) {
                    return false;
                }
                let (ca, cb) = (
                    cov(a, p, label, own, partner),
                    cov(b, p, label, own, partner),
                );
                (c > ca && c >= cb) || (c >= ca && c > cb)
            })
        })
        .collect();
    for i in updates {
        std::mem::swap(&mut label[i], &mut partner[i]);
        own[i] = 1.0 - own[i];
    }
}

struct Dsu(Vec<u32>);
impl Dsu {
    fn new(n: usize) -> Self {
        Dsu((0..n as u32).collect())
    }
    fn find(&mut self, mut a: u32) -> u32 {
        while self.0[a as usize] != a {
            let p = self.0[self.0[a as usize] as usize];
            self.0[a as usize] = p;
            a = p;
        }
        a
    }
    fn union(&mut self, a: u32, b: u32) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            self.0[a.max(b) as usize] = a.min(b);
        }
    }
}

/// Connected regions with the saddle rule. Returns (region per pixel, region count, diag).
pub fn regions_of(label: &[u16], w: usize, h: usize, pal: &[Feat]) -> (Vec<u32>, usize, Vec<u8>) {
    let mut d = Dsu::new(w * h);
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            if x + 1 < w && label[i] == label[i + 1] {
                d.union(i as u32, i as u32 + 1);
            }
            if y + 1 < h && label[i] == label[i + w] {
                d.union(i as u32, (i + w) as u32);
            }
        }
    }
    let mut diag = vec![0u8; (w + 1) * (h + 1)];
    for y in 1..h {
        for x in 1..w {
            let (a, b, c, e) = (y * w - w + x - 1, y * w - w + x, y * w + x - 1, y * w + x);
            let (la, lb) = (label[a], label[b]);
            if la == label[e] && lb == label[c] && la != lb {
                let mut na = 0;
                let mut nb = 0;
                for yy in y.saturating_sub(2)..(y + 2).min(h) {
                    for xx in x.saturating_sub(2)..(x + 2).min(w) {
                        let l = label[yy * w + xx];
                        na += (l == la) as i32;
                        nb += (l == lb) as i32;
                    }
                }
                let join_a = na < nb || (na == nb && pal[la as usize][0] <= pal[lb as usize][0]);
                if join_a {
                    d.union(a as u32, e as u32);
                    diag[y * (w + 1) + x] = 1;
                } else {
                    d.union(b as u32, c as u32);
                    diag[y * (w + 1) + x] = 2;
                }
            }
        }
    }
    // Roots always have the smallest index of their set, so one forward pass numbers them.
    let mut region = vec![0u32; w * h];
    let mut n = 0u32;
    for i in 0..w * h {
        let root = d.find(i as u32) as usize;
        region[i] = if root == i {
            n += 1;
            n - 1
        } else {
            region[root]
        };
    }
    (region, n as usize, diag)
}

/// Merges small regions into their most similar neighbour (relabelling their pixels).
fn merge_small(
    label: &mut [u16],
    region: &[u32],
    nreg: usize,
    w: usize,
    h: usize,
    pal: &[Feat],
    min_area: u32,
) {
    if min_area <= 1 || nreg < 2 {
        return;
    }
    let mut area = vec![0u32; nreg];
    let mut lab = vec![0u16; nreg];
    for (i, &r) in region.iter().enumerate() {
        area[r as usize] += 1;
        lab[r as usize] = label[i];
    }
    let mut perim = vec![0u32; nreg];
    let mut adj: Vec<HashMap<u32, u32>> = vec![HashMap::new(); nreg];
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let r = region[i];
            for (j, ok) in [(i + 1, x + 1 < w), (i + w, y + 1 < h)] {
                if ok && region[j] != r {
                    let s = region[j];
                    *adj[r as usize].entry(s).or_default() += 1;
                    *adj[s as usize].entry(r).or_default() += 1;
                    perim[r as usize] += 1;
                    perim[s as usize] += 1;
                }
            }
            perim[r as usize] +=
                (x == 0) as u32 + (x + 1 == w) as u32 + (y == 0) as u32 + (y + 1 == h) as u32;
        }
    }
    let mut parent: Vec<u32> = (0..nreg as u32).collect();
    let mut order: Vec<u32> = (0..nreg as u32)
        .filter(|&r| area[r as usize] < min_area)
        .collect();
    order.sort_by_key(|&r| area[r as usize]);
    for r in order {
        let ru = r as usize;
        if parent[ru] != r || area[ru] >= min_area || adj[ru].is_empty() {
            continue;
        }
        let c = &pal[lab[ru] as usize];
        let mut best: Option<(f32, u32)> = None;
        let mut min_contrast = f32::MAX;
        for (&s, &len) in &adj[ru] {
            let d = fdist2(c, &pal[lab[s as usize] as usize]);
            min_contrast = min_contrast.min(d);
            let score = d - 1e-4 * len as f32;
            if best.is_none_or(|b| score < b.0) {
                best = Some((score, s));
            }
        }
        // Thin, contrasted features (lines, text) survive.
        let a = area[ru] as f32;
        let p = perim[ru] as f32;
        if a >= 3.0 && p * p / a > 30.0 && min_contrast > 0.15 * 0.15 {
            continue;
        }
        let Some((_, t)) = best else { continue };
        let tu = t as usize;
        parent[ru] = t;
        area[tu] += area[ru];
        let radj = std::mem::take(&mut adj[ru]);
        for (s, len) in radj {
            let su = s as usize;
            adj[su].remove(&r);
            if s != t {
                *adj[tu].entry(s).or_default() += len;
                *adj[su].entry(t).or_default() += len;
            } else {
                perim[tu] = perim[tu].saturating_sub(len);
            }
        }
        adj[tu].remove(&r);
        perim[tu] += perim[ru];
    }
    let mut root = parent.clone();
    for (r, out) in root.iter_mut().enumerate() {
        let mut x = r as u32;
        while parent[x as usize] != x {
            x = parent[x as usize];
        }
        *out = x;
    }
    label
        .par_iter_mut()
        .zip(region.par_iter())
        .for_each(|(l, &r)| {
            let t = root[r as usize];
            if t != r {
                *l = lab[t as usize];
            }
        });
}

/// Full segmentation of feature image `f` with palette `pal`.
pub fn segment(f: &[Feat], w: usize, h: usize, pal: &[Feat], o: &SegOpts) -> Seg {
    let (mut label, mut own, mut partner) = initial_labels(f, w, h, pal, o.tau);
    smooth(f, w, h, pal, o, &mut label, &mut own, &mut partner);
    rescue_ridges(w, h, pal, &mut label, &mut own, &mut partner);
    finish(label, own, partner, w, h, pal, o.min_area)
}

/// Merges small regions, then numbers the final ones.
fn finish(
    mut label: Vec<u16>,
    mut own: Vec<f32>,
    mut partner: Vec<u16>,
    w: usize,
    h: usize,
    pal: &[Feat],
    min_area: u32,
) -> Seg {
    let (region, nreg, _) = regions_of(&label, w, h, pal);
    let before = label.clone();
    merge_small(&mut label, &region, nreg, w, h, pal, min_area);
    for i in 0..label.len() {
        if label[i] != before[i] {
            own[i] = 1.0;
            partner[i] = NO_PARTNER;
        }
    }
    let (region, nreg, diag) = regions_of(&label, w, h, pal);
    let mut regions = vec![RegionInfo { label: 0, area: 0 }; nreg];
    for (i, &r) in region.iter().enumerate() {
        regions[r as usize].label = label[i];
        regions[r as usize].area += 1;
    }
    Seg {
        w,
        h,
        label,
        region,
        own,
        partner,
        diag,
        regions,
    }
}

/// Splits regions along closed edges much sharper than the colour changes inside them, and
/// gives each detached piece its own colour (its mean). A flat shape whose colour is close to
/// part of a gradient (a mountain against a sunset sky) otherwise shares one palette colour,
/// hence one region, with that part of the sky; once split, the gradient stage puts the sky
/// piece back into the sky. `step` is the jump between neighbours that counts as an edge.
pub fn split_by_edges(f: &[Feat], seg: Seg, pal: &mut Vec<Feat>, step: f32, min_area: u32) -> Seg {
    let (w, h, n) = (seg.w, seg.h, seg.w * seg.h);
    let (reg, s2) = (&seg.region, step * step);
    let mut d = Dsu::new(n);
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            if x + 1 < w && reg[i] == reg[i + 1] && fdist2(&f[i], &f[i + 1]) < s2 {
                d.union(i as u32, i as u32 + 1);
            }
            if y + 1 < h && reg[i] == reg[i + w] && fdist2(&f[i], &f[i + w]) < s2 {
                d.union(i as u32, (i + w) as u32);
            }
        }
    }
    let root: Vec<u32> = (0..n as u32).map(|i| d.find(i)).collect();
    let mut area = vec![0u32; n];
    for &r in &root {
        area[r as usize] += 1;
    }
    let big = |r: u32| area[r as usize] >= min_area.max(16);
    let mut sum: HashMap<u32, [f64; 4]> = HashMap::new();
    // Pixels whose four neighbours are in the same piece: JPEG ringing closes thin slivers
    // along edges, which have almost none.
    let mut core: HashMap<u32, u32> = HashMap::new();
    for (i, &r) in root.iter().enumerate() {
        if big(r) {
            let s = sum.entry(r).or_default();
            for k in 0..4 {
                s[k] += f[i][k] as f64;
            }
            let (x, y) = (i % w, i / w);
            if x > 0
                && x + 1 < w
                && y > 0
                && y + 1 < h
                && [i - 1, i + 1, i - w, i + w].iter().all(|&j| root[j] == r)
            {
                *core.entry(r).or_default() += 1;
            }
        }
    }
    let mean = |r: u32| -> Feat { sum[&r].map(|v| (v / area[r as usize] as f64) as f32) };
    // Largest piece of each region keeps the region's colour.
    let mut main = vec![u32::MAX; seg.regions.len()];
    for &r in sum.keys() {
        let m = &mut main[reg[r as usize] as usize];
        if *m == u32::MAX || area[r as usize] > area[*m as usize] {
            *m = r;
        }
    }
    let mut new_label: HashMap<u32, u16> = HashMap::new();
    let mut pieces: Vec<u32> = sum.keys().copied().collect();
    pieces.sort_unstable();
    for r in pieces {
        let m = main[reg[r as usize] as usize];
        let solid = core.get(&r).is_some_and(|&c| c >= 24);
        if r != m && solid && pal.len() < 4096 && fdist2(&mean(r), &mean(m)) >= 1e-4 {
            new_label.insert(r, pal.len() as u16);
            pal.push(mean(r));
        }
    }
    if new_label.is_empty() {
        return seg;
    }
    let Seg {
        mut label,
        own,
        partner,
        ..
    } = seg;
    for (i, r) in root.iter().enumerate() {
        if let Some(&l) = new_label.get(r) {
            label[i] = l;
        }
    }
    finish(label, own, partner, w, h, pal, min_area)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pal2() -> Vec<Feat> {
        vec![[1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 0.0, 1.0]]
    }

    #[test]
    fn diagonal_line_is_one_region() {
        let (w, h) = (8, 8);
        let mut f = vec![[1.0, 0.0, 0.0, 1.0]; w * h];
        for k in 0..8 {
            f[k * w + k] = [0.0, 0.0, 0.0, 1.0];
        }
        let s = segment(
            &f,
            w,
            h,
            &pal2(),
            &SegOpts {
                lambda: 0.0,
                tau: 0.04,
                min_area: 1,
            },
        );
        let line: Vec<u32> = (0..8).map(|k| s.region[k * w + k]).collect();
        assert!(line.iter().all(|&r| r == line[0]));
        // The white background is split in two by the joined black diagonal.
        assert_eq!(s.regions.len(), 3);
    }

    #[test]
    fn blended_pixel_is_detected() {
        let (w, h) = (6, 1);
        let f = vec![
            [1.0, 0.0, 0.0, 1.0],
            [1.0, 0.0, 0.0, 1.0],
            [0.3, 0.0, 0.0, 1.0],
            [0.0, 0.0, 0.0, 1.0],
            [0.0, 0.0, 0.0, 1.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let s = segment(
            &f,
            w,
            h,
            &pal2(),
            &SegOpts {
                lambda: 1.0,
                tau: 0.04,
                min_area: 1,
            },
        );
        assert_eq!(s.label[2], 1);
        assert_eq!(s.partner[2], 0);
        assert!((s.own[2] - 0.7).abs() < 1e-4);
    }

    /// A faint line split over two rows has no pixel nearest to black: it must still be found.
    #[test]
    fn faint_split_line_survives() {
        let (w, h) = (30, 9);
        let (white, black) = ([1.0, 0.0, 0.0, 1.0], [0.17, 0.0, 0.0, 1.0]);
        let grey: Feat = std::array::from_fn(|k| white[k] + 0.35 * (black[k] - white[k]));
        let mut f = vec![white; w * h];
        for x in 0..w {
            f[3 * w + x] = grey;
            f[4 * w + x] = grey;
        }
        let s = segment(
            &f,
            w,
            h,
            &[white, black],
            &SegOpts {
                lambda: 0.0,
                tau: 0.04,
                min_area: 1,
            },
        );
        for x in 0..w {
            assert!((3..=4).any(|y| s.label[y * w + x] == 1), "gap at x={x}");
        }
    }

    /// JPEG drops the chroma of an edge pixel between dark blue and white: the grey pixel
    /// must stay a blue/white blend, not become a speck of the green that a neighbouring
    /// grey (itself a blend) happens to be nearest to.
    #[test]
    fn colourless_jpeg_edge_keeps_its_true_partner() {
        let white = [1.0, 0.0, 0.0, 1.0];
        let green = [0.722, -0.060, 0.016, 1.0];
        let blue = [0.379, 0.010, -0.047, 1.0];
        let (w, h) = (5, 3);
        let mut f = vec![white; w * h];
        for x in 0..w {
            f[2 * w + x] = blue;
        }
        f[w + 1] = [0.78, 0.0, 0.0, 1.0];
        f[w + 2] = [0.51, 0.0, 0.0, 1.0];
        f[w + 3] = blue;
        f[w + 4] = blue;
        let s = segment(
            &f,
            w,
            h,
            &[white, green, blue],
            &SegOpts {
                lambda: 0.0,
                tau: 0.04,
                min_area: 1,
            },
        );
        assert_eq!((s.label[w + 2], s.partner[w + 2]), (2, 0));
    }

    #[test]
    fn speck_is_merged() {
        let (w, h) = (10, 10);
        let mut f = vec![[1.0, 0.0, 0.0, 1.0]; w * h];
        f[55] = [0.0, 0.0, 0.0, 1.0];
        let s = segment(
            &f,
            w,
            h,
            &pal2(),
            &SegOpts {
                lambda: 0.0,
                tau: 0.04,
                min_area: 4,
            },
        );
        assert_eq!(s.regions.len(), 1);
    }
}
