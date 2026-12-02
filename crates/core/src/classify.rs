//! Automatic mode: picks the engine from simple image statistics (a few milliseconds).
//!
//! - Pixel art: an integer enlargement of a sprite ([`crate::pixelart::upscale_grid`]), or a
//!   small image (≤ 256 px) with few exact colours and hard edges (no anti-aliasing).
//! - Line art: two tones (background, ink and their blends), little ink, and thin ink (almost
//!   no ink pixel has a 7×7 neighbourhood made only of ink).
//! - Photo: many colours and few flat areas (under 40 % of pixels equal to their 4
//!   neighbours; a synthetic blurred scene is at 34 %, flat illustrations above 75 %, smooth
//!   gradients 29–49 % but with fewer colours or, in JPEG, at 47 %).
//! - Illustration otherwise.

use crate::Raster;
use crate::pipeline::Mode;
use std::collections::{HashMap, HashSet};

/// Measures behind the decision (exposed for tests and tuning).
#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub grid: bool,
    pub side: u32,
    /// Distinct 8-bit colours of the full image (counted up to 4097).
    pub colours: usize,
    /// Share of anti-aliased steps between common colours (small images, few colours).
    pub soft: f64,
    /// Share of pixels whose 4 neighbours all have the same 8-bit colour.
    pub flat: f64,
    /// Lightness difference between background and ink (OKLab L).
    pub contrast: f64,
    /// Share of pixels explained as background, ink or a blend of the two.
    pub two_tone: f64,
    /// Share of pixels mostly ink.
    pub ink: f64,
    /// Share of ink pixels inside a 7×7 block of ink.
    pub thick: f64,
}

/// Whether `p` is a mix of `a` and `b` (8-bit, same weight on every channel within ±3).
fn is_mix(p: [u8; 4], a: [u8; 4], b: [u8; 4]) -> bool {
    let (mut num, mut den) = (0.0, 0.0);
    for k in 0..4 {
        let d = a[k] as f64 - b[k] as f64;
        num += (p[k] as f64 - b[k] as f64) * d;
        den += d * d;
    }
    if den < 30.0 * 30.0 {
        return false;
    }
    let t = num / den;
    (0.08..=0.92).contains(&t)
        && (0..4)
            .all(|k| (p[k] as f64 - (b[k] as f64 + t * (a[k] as f64 - b[k] as f64))).abs() <= 3.0)
}

/// Share of soft steps: between two different common colours (each on at least 4 pixels and
/// 0.2 % of the image), a pixel of a third colour that is uncommon or an exact mix of the two
/// (an anti-aliasing blend; a straight edge at a sub-pixel position gives a whole line of one
/// mix). Pixel art steps straight from one colour to the other, or through an outline colour.
fn soft_edges(keys: &[[u8; 4]], w: usize, h: usize) -> f64 {
    let mut count: HashMap<[u8; 4], usize> = HashMap::new();
    for &k in keys {
        *count.entry(k).or_default() += 1;
    }
    let min = 4.max(keys.len() / 500);
    let common = |k: [u8; 4]| count[&k] >= min;
    let (mut soft, mut all) = (0usize, 0usize);
    for y in 0..h {
        for x in 0..w {
            let p = keys[y * w + x];
            let mut step = |a: [u8; 4], b: [u8; 4]| {
                if a != b && common(a) && common(b) {
                    all += 1;
                    if p != a && p != b && (!common(p) || is_mix(p, a, b)) {
                        soft += 1;
                    }
                }
            };
            if x > 0 && x + 1 < w {
                step(keys[y * w + x - 1], keys[y * w + x + 1]);
            }
            if y > 0 && y + 1 < h {
                step(keys[(y - 1) * w + x], keys[(y + 1) * w + x]);
            }
        }
    }
    soft as f64 / all.max(1) as f64
}

pub fn stats(src: &Raster) -> Stats {
    let keys = crate::pixelart::keys(src);
    let mut st = Stats {
        grid: crate::pixelart::upscale_grid_keys(src, &keys).is_some(),
        side: src.w.max(src.h),
        ..Default::default()
    };
    let mut seen: HashSet<[u8; 4]> = HashSet::new();
    for (i, &k) in keys.iter().enumerate() {
        if seen.len() > 4096 {
            break;
        }
        // Runs of one colour (flat areas) are looked up once.
        if i == 0 || keys[i - 1] != k {
            seen.insert(k);
        }
    }
    st.colours = seen.len();
    if st.side <= 256 && st.colours <= 64 {
        st.soft = soft_edges(&keys, src.w as usize, src.h as usize);
    }

    let r = src.fit_within(512);
    let (w, h) = (r.w as usize, r.h as usize);
    if w < 3 || h < 3 {
        return st;
    }
    let lab = r.oklab_over([1.0, 1.0, 1.0]);
    let key = |i: usize| -> [i32; 3] {
        let c = lab[i];
        [
            (c[0] * 255.0).round() as i32,
            (c[1] * 500.0).round() as i32,
            (c[2] * 500.0).round() as i32,
        ]
    };
    let keys: Vec<[i32; 3]> = (0..w * h).map(key).collect();
    let mut flat = 0usize;
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let i = y * w + x;
            if [i - 1, i + 1, i - w, i + w]
                .iter()
                .all(|&j| keys[j] == keys[i])
            {
                flat += 1;
            }
        }
    }
    st.flat = flat as f64 / ((w - 2) * (h - 2)) as f64;

    // Background: the most common coarse colour; ink: the darkest percentile.
    // (Every 4th pixel is enough to find the most common colour.)
    let mut bins: HashMap<[i32; 3], (usize, [f64; 3])> = HashMap::new();
    for c in lab.iter().step_by(4) {
        let k = [
            (c[0] * 32.0) as i32,
            (c[1] * 64.0) as i32,
            (c[2] * 64.0) as i32,
        ];
        let e = bins.entry(k).or_insert((0, [0.0; 3]));
        e.0 += 1;
        for j in 0..3 {
            e.1[j] += c[j] as f64;
        }
    }
    let (n, sum) = bins
        .values()
        .max_by_key(|b| b.0)
        .copied()
        .unwrap_or_default();
    let bg = sum.map(|s| s / n.max(1) as f64);
    let mut ls: Vec<f32> = lab.iter().map(|c| c[0]).collect();
    let k = ls.len() / 200;
    let dark = *ls.select_nth_unstable_by(k, f32::total_cmp).1 as f64;
    st.contrast = bg[0] - dark;
    if st.contrast < 0.3 {
        return st;
    }
    let mut ink = [0.0f64; 3];
    let mut ni = 0usize;
    for c in &lab {
        if (c[0] as f64) <= dark + 0.1 * st.contrast {
            for j in 0..3 {
                ink[j] += c[j] as f64;
            }
            ni += 1;
        }
    }
    let ink = ink.map(|s| s / ni.max(1) as f64);
    let mut is_ink = vec![false; w * h];
    let mut explained = 0usize;
    for (i, c) in lab.iter().enumerate() {
        let t = ((bg[0] - c[0] as f64) / (bg[0] - ink[0])).clamp(0.0, 1.0);
        let d2: f64 = (1..3)
            .map(|j| {
                let m = bg[j] + t * (ink[j] - bg[j]);
                (c[j] as f64 - m).powi(2)
            })
            .sum();
        let dl = (c[0] as f64 - (bg[0] + t * (ink[0] - bg[0]))).abs();
        if d2 < 0.03 * 0.03 && dl < 0.03 {
            explained += 1;
        }
        is_ink[i] = t > 0.5;
    }
    st.two_tone = explained as f64 / (w * h) as f64;
    let total_ink = is_ink.iter().filter(|&&b| b).count();
    st.ink = total_ink as f64 / (w * h) as f64;
    // 7×7 erosion, separable: runs of 7 ink pixels along rows, then along columns.
    let mut row = vec![false; w * h];
    for y in 0..h {
        let mut run = 0;
        for x in 0..w {
            run = if is_ink[y * w + x] { run + 1 } else { 0 };
            if run >= 7 {
                row[y * w + x - 3] = true;
            }
        }
    }
    let mut core = 0usize;
    for x in 0..w {
        let mut run = 0;
        for y in 0..h {
            run = if row[y * w + x] { run + 1 } else { 0 };
            if run >= 7 {
                core += 1;
            }
        }
    }
    st.thick = core as f64 / total_ink.max(1) as f64;
    st
}

/// The engine for `src` in automatic mode.
pub fn classify(src: &Raster) -> Mode {
    decide(&stats(src))
}

pub fn decide(s: &Stats) -> Mode {
    if s.grid || (s.side <= 256 && s.colours <= 64 && s.soft < 0.02) {
        Mode::PixelArt
    } else if s.contrast >= 0.3
        && s.two_tone >= 0.97
        && (0.001..=0.3).contains(&s.ink)
        && s.thick <= 0.1
    {
        Mode::LineArt
    } else if s.colours > 4096 && s.flat < 0.4 {
        Mode::Photo
    } else {
        Mode::Illustration
    }
}
