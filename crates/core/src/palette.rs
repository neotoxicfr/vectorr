//! Palette estimation for flat-colour artwork.
//!
//! Works on per-pixel features `F = [L·α, a·α, b·α, α]` (premultiplied OKLab + alpha), so a
//! fully transparent pixel is the origin and opaque colours are plain OKLab.
//!
//! 1. Pixels whose 4-neighbours all look alike are "pure"; edge pixels are mostly blends of
//!    two colours (anti-aliasing) and only get a small weight.
//! 2. Features are binned (≈1.6 ΔE cells) to make the rest independent of image size.
//! 3. Divisive clustering: the cluster with the largest error is split along its principal
//!    axis at the best threshold (Otsu on the projection), then refined by 2-means. A split
//!    is kept only if both halves have enough support and are at least `min_sep` apart.
//! 4. Centres that are only blends of two other centres (seen mostly on edges) are dropped.
//! 5. Final centres are the mean of their pure pixels.

use crate::color::{linear_to_oklab, linear_to_srgb_f, oklab_to_linear, srgb_to_linear_f};
use rayon::prelude::*;
use std::collections::HashMap;

pub type Feat = [f32; 4];

#[inline]
pub fn fdist2(a: &Feat, b: &Feat) -> f32 {
    let mut s = 0.0;
    for i in 0..4 {
        let d = a[i] - b[i];
        s += d * d;
    }
    s
}

/// Options derived from the user settings.
#[derive(Clone, Debug)]
pub struct PaletteOpts {
    /// Minimum distance between two colours (OKLab units, 0.01 = 1 ΔE).
    pub min_sep: f32,
    /// Minimum weighted support of a colour, in pixels.
    pub min_support: f32,
    /// Upper bound on the number of colours.
    pub max_colors: usize,
}

/// Noise level and purity of each pixel.
pub struct Purity {
    pub pure: Vec<bool>,
    /// Edge threshold used (OKLab units).
    pub tau: f32,
}

/// Marks pixels whose 4-neighbours are all within an adaptive threshold.
pub fn purity(f: &[Feat], w: usize, h: usize) -> Purity {
    let maxd: Vec<f32> = (0..f.len())
        .into_par_iter()
        .map(|i| {
            let (x, y) = (i % w, i / w);
            let mut m: f32 = 0.0;
            if x > 0 {
                m = m.max(fdist2(&f[i], &f[i - 1]));
            }
            if x + 1 < w {
                m = m.max(fdist2(&f[i], &f[i + 1]));
            }
            if y > 0 {
                m = m.max(fdist2(&f[i], &f[i - w]));
            }
            if y + 1 < h {
                m = m.max(fdist2(&f[i], &f[i + w]));
            }
            m.sqrt()
        })
        .collect();
    let mut sample: Vec<f32> = maxd
        .iter()
        .step_by((maxd.len() / 20_000).max(1))
        .copied()
        .collect();
    sample.sort_by(f32::total_cmp);
    let p60 = sample.get(sample.len() * 6 / 10).copied().unwrap_or(0.0);
    let tau = 0.04 + 1.5 * p60;
    Purity {
        pure: maxd.par_iter().map(|&d| d < tau).collect(),
        tau,
    }
}

#[derive(Clone, Copy)]
struct Bin {
    f: Feat,
    w: f32,
    pure: f32,
}

fn bin_key(f: &Feat) -> u32 {
    let q = |v: f32, lo: f32, hi: f32, n: u32| -> u32 {
        (((v - lo) / (hi - lo)) * n as f32).clamp(0.0, n as f32 - 1.0) as u32
    };
    q(f[0], 0.0, 1.0, 64)
        | q(f[1], -0.4, 0.4, 64) << 6
        | q(f[2], -0.4, 0.4, 64) << 12
        | q(f[3], 0.0, 1.0, 16) << 18
}

fn make_bins(f: &[Feat], pure: &[bool]) -> Vec<Bin> {
    /// Per bin: weighted feature sum, weight, pure-pixel count.
    type Acc = HashMap<u32, ([f64; 4], f64, f64)>;
    let maps: Vec<Acc> = f
        .par_chunks(65_536)
        .zip(pure.par_chunks(65_536))
        .map(|(fs, ps)| {
            let mut m = Acc::new();
            for (v, &p) in fs.iter().zip(ps) {
                let wt = if p { 1.0 } else { 0.25 };
                let e = m.entry(bin_key(v)).or_insert(([0.0; 4], 0.0, 0.0));
                for (s, x) in e.0.iter_mut().zip(v) {
                    *s += *x as f64 * wt;
                }
                e.1 += wt;
                if p {
                    e.2 += 1.0;
                }
            }
            m
        })
        .collect();
    let mut all: HashMap<u32, ([f64; 4], f64, f64)> = HashMap::new();
    for m in maps {
        for (k, v) in m {
            let e = all.entry(k).or_insert(([0.0; 4], 0.0, 0.0));
            for i in 0..4 {
                e.0[i] += v.0[i];
            }
            e.1 += v.1;
            e.2 += v.2;
        }
    }
    let mut bins: Vec<Bin> = all
        .into_values()
        .map(|(s, w, p)| Bin {
            f: s.map(|v| (v / w) as f32),
            w: w as f32,
            pure: p as f32,
        })
        .collect();
    bins.sort_by(|a, b| b.w.total_cmp(&a.w));
    bins
}

fn mean(bins: &[Bin], idx: &[usize]) -> (Feat, f32) {
    let mut s = [0f64; 4];
    let mut w = 0f64;
    for &i in idx {
        for (k, sk) in s.iter_mut().enumerate() {
            *sk += bins[i].f[k] as f64 * bins[i].w as f64;
        }
        w += bins[i].w as f64;
    }
    if w == 0.0 {
        return ([0.0; 4], 0.0);
    }
    (s.map(|v| (v / w) as f32), w as f32)
}

fn sse(bins: &[Bin], idx: &[usize], c: &Feat) -> f32 {
    idx.iter().map(|&i| fdist2(&bins[i].f, c) * bins[i].w).sum()
}

/// Splits a cluster in two: principal axis, best threshold, then a few 2-means passes.
fn split(bins: &[Bin], idx: &[usize]) -> Option<(Vec<usize>, Vec<usize>)> {
    if idx.len() < 2 {
        return None;
    }
    let (m, _) = mean(bins, idx);
    let mut cov = [[0f64; 4]; 4];
    for &i in idx {
        let d: [f64; 4] = std::array::from_fn(|k| (bins[i].f[k] - m[k]) as f64);
        for a in 0..4 {
            for b in 0..4 {
                cov[a][b] += d[a] * d[b] * bins[i].w as f64;
            }
        }
    }
    let mut v = [1.0f64, 0.3, 0.2, 0.1];
    for _ in 0..30 {
        let mut nv = [0f64; 4];
        for a in 0..4 {
            for b in 0..4 {
                nv[a] += cov[a][b] * v[b];
            }
        }
        let n = nv.iter().map(|x| x * x).sum::<f64>().sqrt();
        if n < 1e-18 {
            return None;
        }
        v = nv.map(|x| x / n);
    }
    let mut proj: Vec<(f64, usize)> = idx
        .iter()
        .map(|&i| ((0..4).map(|k| (bins[i].f[k] - m[k]) as f64 * v[k]).sum(), i))
        .collect();
    proj.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Otsu along the axis: maximise between-class variance.
    let total_w: f64 = proj.iter().map(|p| bins[p.1].w as f64).sum();
    let total_s: f64 = proj.iter().map(|p| p.0 * bins[p.1].w as f64).sum();
    let (mut w0, mut s0, mut best, mut cut) = (0f64, 0f64, -1f64, 0usize);
    for (k, p) in proj.iter().enumerate().take(proj.len() - 1) {
        w0 += bins[p.1].w as f64;
        s0 += p.0 * bins[p.1].w as f64;
        let w1 = total_w - w0;
        if w0 <= 0.0 || w1 <= 0.0 {
            continue;
        }
        let d = s0 / w0 - (total_s - s0) / w1;
        let between = w0 * w1 * d * d;
        if between > best {
            best = between;
            cut = k + 1;
        }
    }
    if cut == 0 {
        return None;
    }
    let mut a: Vec<usize> = proj[..cut].iter().map(|p| p.1).collect();
    let mut b: Vec<usize> = proj[cut..].iter().map(|p| p.1).collect();
    for _ in 0..6 {
        let (ca, _) = mean(bins, &a);
        let (cb, _) = mean(bins, &b);
        let (na, nb): (Vec<usize>, Vec<usize>) = idx
            .iter()
            .partition(|&&i| fdist2(&bins[i].f, &ca) <= fdist2(&bins[i].f, &cb));
        if na.is_empty() || nb.is_empty() || na == a {
            break;
        }
        a = na;
        b = nb;
    }
    Some((a, b))
}

/// Distance from `p` to the segment `[a, b]` extended by 30 % at each end, in feature space.
/// The extension catches overshoots (JPEG ringing: a dark seam darker than the dark side).
fn seg_dist(p: &Feat, a: &Feat, b: &Feat) -> f32 {
    let ab: Feat = std::array::from_fn(|k| b[k] - a[k]);
    let ap: Feat = std::array::from_fn(|k| p[k] - a[k]);
    let l2: f32 = ab.iter().map(|v| v * v).sum();
    let t = if l2 > 0.0 {
        (ab.iter().zip(&ap).map(|(x, y)| x * y).sum::<f32>() / l2).clamp(-0.3, 1.3)
    } else {
        0.0
    };
    let q: Feat = std::array::from_fn(|k| a[k] + t * ab[k]);
    let d = fdist2(p, &q).sqrt();
    // Images are anti-aliased in gamma sRGB, where the mix of two saturated colours is a curve
    // in OKLab: also measure against that mix (opaque colours).
    if p[3] < 0.99 || a[3] < 0.99 || b[3] < 0.99 {
        return d;
    }
    let g = |c: &Feat| oklab_to_linear([c[0], c[1], c[2]]).map(linear_to_srgb_f);
    let (gp, ga, gb) = (g(p), g(a), g(b));
    let gab: [f32; 3] = std::array::from_fn(|k| gb[k] - ga[k]);
    let l2: f32 = gab.iter().map(|v| v * v).sum();
    if l2 <= 0.0 {
        return d;
    }
    let t = ((0..3).map(|k| (gp[k] - ga[k]) * gab[k]).sum::<f32>() / l2).clamp(0.0, 1.0);
    let m = linear_to_oklab(std::array::from_fn(|k| {
        srgb_to_linear_f(ga[k] + t * gab[k])
    }));
    d.min(fdist2(p, &[m[0], m[1], m[2], 1.0]).sqrt())
}

/// Estimates the palette. Returns centres sorted by support (largest first).
pub fn estimate(f: &[Feat], pure: &[bool], o: &PaletteOpts) -> Vec<Feat> {
    let pure_frac = pure.iter().filter(|&&p| p).count() as f32 / pure.len().max(1) as f32;
    // Too few pure pixels (photo, heavy noise): every pixel counts the same.
    let all_pure;
    let pure = if pure_frac < 0.2 {
        all_pure = vec![true; pure.len()];
        &all_pure[..]
    } else {
        pure
    };
    let bins = make_bins(f, pure);
    if bins.is_empty() {
        return vec![];
    }
    struct Cl {
        idx: Vec<usize>,
        err: f32,
        done: bool,
    }
    let all: Vec<usize> = (0..bins.len()).collect();
    let (c0, _) = mean(&bins, &all);
    let mut cls = vec![Cl {
        err: sse(&bins, &all, &c0),
        idx: all,
        done: false,
    }];
    let min_sep2 = o.min_sep * o.min_sep;
    while cls.len() < o.max_colors {
        let Some(k) = (0..cls.len())
            .filter(|&k| !cls[k].done)
            .max_by(|&a, &b| cls[a].err.total_cmp(&cls[b].err))
        else {
            break;
        };
        let ok = split(&bins, &cls[k].idx).and_then(|(a, b)| {
            let (ca, wa) = mean(&bins, &a);
            let (cb, wb) = mean(&bins, &b);
            (wa >= o.min_support && wb >= o.min_support && fdist2(&ca, &cb) >= min_sep2)
                .then_some((a, b, ca, cb))
        });
        match ok {
            Some((a, b, ca, cb)) => {
                let ea = sse(&bins, &a, &ca);
                let eb = sse(&bins, &b, &cb);
                cls[k] = Cl {
                    idx: a,
                    err: ea,
                    done: false,
                };
                cls.push(Cl {
                    idx: b,
                    err: eb,
                    done: false,
                });
            }
            None => cls[k].done = true,
        }
    }
    let mut centres: Vec<Feat> = cls.iter().map(|c| mean(&bins, &c.idx).0).collect();
    lloyd(&bins, &mut centres);
    if add_peaks(&bins, &mut centres, o) {
        lloyd(&bins, &mut centres);
    }

    // Drop blends: a centre lying between two others and seen mostly on edges.
    loop {
        let assign: Vec<usize> = bins.par_iter().map(|b| nearest(&centres, &b.f).0).collect();
        let mut sup = vec![(0f32, 0f32); centres.len()];
        for (b, &a) in bins.iter().zip(&assign) {
            sup[a].0 += b.w;
            sup[a].1 += b.pure;
        }
        let mut drop = None;
        for k in 0..centres.len() {
            let pure_ratio = sup[k].1 / sup[k].0.max(1e-6);
            if pure_ratio >= 0.35 || sup[k].0 <= 0.0 {
                continue;
            }
            let mut is_blend = false;
            for i in 0..centres.len() {
                for j in i + 1..centres.len() {
                    if i != k
                        && j != k
                        && seg_dist(&centres[k], &centres[i], &centres[j]) < o.min_sep * 0.5
                    {
                        is_blend = true;
                    }
                }
            }
            if is_blend && drop.is_none_or(|d: usize| sup[k].0 < sup[d].0) {
                drop = Some(k);
            }
        }
        // Colours with no support at all are useless too.
        if drop.is_none() {
            drop = (0..centres.len()).find(|&k| sup[k].0 <= 0.0);
        }
        match drop {
            Some(k) if centres.len() > 1 => {
                centres.remove(k);
            }
            _ => break,
        }
    }

    // Final centres: mean of the pure pixels of each cluster (exact flat colours).
    let assign: Vec<usize> = bins.par_iter().map(|b| nearest(&centres, &b.f).0).collect();
    let mut acc = vec![([0f64; 4], 0f64, 0f64); centres.len()];
    for (b, &a) in bins.iter().zip(&assign) {
        for k in 0..4 {
            acc[a].0[k] += b.f[k] as f64 * b.pure as f64;
        }
        acc[a].1 += b.pure as f64;
        acc[a].2 += b.w as f64;
    }
    for (c, (s, p, _)) in centres.iter_mut().zip(&acc) {
        if *p >= 4.0 {
            *c = s.map(|v| (v / p) as f32);
        }
    }
    let mut order: Vec<usize> = (0..centres.len()).collect();
    order.sort_by(|&a, &b| acc[b].2.total_cmp(&acc[a].2));
    order.into_iter().map(|i| centres[i]).collect()
}

/// Global refinement: weighted Lloyd on the bins.
fn lloyd(bins: &[Bin], centres: &mut [Feat]) {
    for _ in 0..8 {
        let assign: Vec<usize> = bins.par_iter().map(|b| nearest(centres, &b.f).0).collect();
        let mut acc = vec![([0f64; 4], 0f64); centres.len()];
        for (b, &a) in bins.iter().zip(&assign) {
            for k in 0..4 {
                acc[a].0[k] += b.f[k] as f64 * b.w as f64;
            }
            acc[a].1 += b.w as f64;
        }
        for (c, (s, w)) in centres.iter_mut().zip(&acc) {
            if *w > 0.0 {
                *c = s.map(|v| (v / w) as f32);
            }
        }
    }
}

/// Flat colours the splits missed. A cluster cut along a gradient (a sky) gives two halves too
/// close to keep, and is never split again: a flat area lying on that gradient stays merged in
/// it. A flat area is a peak of pure pixels (its neighbourhood holds far more than the ring
/// around it), unlike a gradient, which spreads them evenly; each peak far from every centre
/// becomes a colour. Returns whether any was added.
fn add_peaks(bins: &[Bin], centres: &mut Vec<Feat>, o: &PaletteOpts) -> bool {
    const R: f32 = 0.03;
    let mut cand: Vec<usize> = (0..bins.len())
        .filter(|&i| bins[i].pure >= o.min_support)
        .collect();
    cand.sort_by(|&a, &b| bins[b].pure.total_cmp(&bins[a].pure));
    cand.truncate(64);
    let mut added = false;
    for i in cand {
        if centres.len() >= o.max_colors {
            break;
        }
        let (mut core, mut ring, mut sum) = (0f32, 0f32, [0f32; 4]);
        for b in bins {
            let d2 = fdist2(&b.f, &bins[i].f);
            if d2 < R * R {
                core += b.pure;
                for k in 0..4 {
                    sum[k] += b.f[k] * b.pure;
                }
            } else if d2 < 4.0 * R * R {
                ring += b.pure;
            }
        }
        let c = sum.map(|v| v / core.max(1e-6));
        if core >= 3.0 * ring && nearest(centres, &c).1 >= o.min_sep * o.min_sep {
            centres.push(c);
            added = true;
        }
    }
    added
}

/// Index and squared distance of the nearest centre.
#[inline]
pub fn nearest(c: &[Feat], f: &Feat) -> (usize, f32) {
    let mut best = (0, f32::MAX);
    for (i, ci) in c.iter().enumerate() {
        let d = fdist2(ci, f);
        if d < best.1 {
            best = (i, d);
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::srgb8_to_oklab;

    fn feat(rgb: [u8; 3]) -> Feat {
        let l = srgb8_to_oklab(rgb);
        [l[0], l[1], l[2], 1.0]
    }

    /// Four flat colours in vertical bands with blended (anti-aliased) seams.
    fn bands() -> (Vec<Feat>, usize, usize, Vec<[u8; 3]>) {
        let cols = vec![[250, 250, 245], [220, 30, 40], [20, 60, 160], [15, 15, 15]];
        let (w, h) = (120, 40);
        let mut f = Vec::new();
        for _y in 0..h {
            for x in 0..w {
                let band = x / 30;
                let c = if x % 30 == 0 && band > 0 {
                    let (a, b) = (srgb8_to_oklab(cols[band - 1]), srgb8_to_oklab(cols[band]));
                    let l: [f32; 3] = std::array::from_fn(|k| 0.5 * (a[k] + b[k]));
                    [l[0], l[1], l[2], 1.0]
                } else {
                    feat(cols[band])
                };
                f.push(c);
            }
        }
        (f, w, h, cols)
    }

    #[test]
    fn finds_four_colours_without_blends() {
        let (f, w, h, cols) = bands();
        let p = purity(&f, w, h);
        let c = estimate(
            &f,
            &p.pure,
            &PaletteOpts {
                min_sep: 0.04,
                min_support: 8.0,
                max_colors: 64,
            },
        );
        assert_eq!(c.len(), 4, "{c:?}");
        for col in cols {
            let t = feat(col);
            let (_, d) = nearest(&c, &t);
            assert!(d.sqrt() < 0.01, "colour {col:?} missing");
        }
    }

    /// JPEG ringing: a seam darker than the dark side must not become a palette colour.
    #[test]
    fn overshoot_seam_is_dropped() {
        let (w, h) = (60, 40);
        let (light, dark) = (feat([253, 250, 245]), feat([21, 21, 21]));
        let mut f = Vec::new();
        for _y in 0..h {
            for x in 0..w {
                f.push(match x {
                    0..30 => light,
                    30 => [0.6, 0.0, 0.0, 1.0],
                    31 => [0.0, 0.0, 0.0, 1.0],
                    _ => dark,
                });
            }
        }
        let p = purity(&f, w, h);
        let c = estimate(
            &f,
            &p.pure,
            &PaletteOpts {
                min_sep: 0.04,
                min_support: 8.0,
                max_colors: 64,
            },
        );
        assert_eq!(c.len(), 2, "{c:?}");
    }

    #[test]
    fn single_colour_and_transparent() {
        let f = vec![feat([10, 200, 30]); 100];
        let p = purity(&f, 10, 10);
        let c = estimate(
            &f,
            &p.pure,
            &PaletteOpts {
                min_sep: 0.04,
                min_support: 4.0,
                max_colors: 64,
            },
        );
        assert_eq!(c.len(), 1);
        let t = vec![[0.0; 4]; 100];
        let c = estimate(
            &t,
            &p.pure,
            &PaletteOpts {
                min_sep: 0.04,
                min_support: 4.0,
                max_colors: 64,
            },
        );
        assert_eq!(c, vec![[0.0; 4]]);
    }
}
