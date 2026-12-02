//! Fidelity of a vector result against its source: SSIM, PSNR and mean ΔE (OKLab).
//! Both images are composited over white first, as a viewer would show them.

use crate::color::{delta_e, linear_to_oklab, linear_to_srgb_f};
use crate::doc::VectorDoc;
use crate::raster::Raster;
use crate::render::render_raster;
use rayon::prelude::*;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Fidelity {
    /// Structural similarity of luma, 1.0 = identical.
    pub ssim: f64,
    /// Peak signal-to-noise ratio on 8-bit sRGB, dB (capped at 99).
    pub psnr: f64,
    /// Mean OKLab ΔE ×100.
    pub delta_e: f64,
}

fn over_white(p: [f32; 4]) -> [f32; 3] {
    let a = p[3].clamp(0.0, 1.0);
    [0, 1, 2].map(|i| p[i] * a + (1.0 - a))
}

fn luma(r: &Raster) -> Vec<f32> {
    r.px.par_iter()
        .map(|&p| {
            let c = over_white(p).map(linear_to_srgb_f);
            0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
        })
        .collect()
}

/// Separable Gaussian blur, σ = 1.5, radius 5 (the classic SSIM window), edges clamped.
fn blur(v: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut k = [0.0f32; 11];
    for (i, v) in k.iter_mut().enumerate() {
        let x = i as f32 - 5.0;
        *v = (-x * x / 4.5).exp();
    }
    let total: f32 = k.iter().sum();
    let k = k.map(|v| v / total);
    let mut tmp = vec![0.0; v.len()];
    tmp.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            let mut s = 0.0;
            for (j, kv) in k.iter().enumerate() {
                let xx = (x as isize + j as isize - 5).clamp(0, w as isize - 1) as usize;
                s += kv * v[y * w + xx];
            }
            *o = s;
        }
    });
    let mut out = vec![0.0; v.len()];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            let mut s = 0.0;
            for (j, kv) in k.iter().enumerate() {
                let yy = (y as isize + j as isize - 5).clamp(0, h as isize - 1) as usize;
                s += kv * tmp[yy * w + x];
            }
            *o = s;
        }
    });
    out
}

/// Mean SSIM of luma between two rasters of the same size.
pub fn ssim(a: &Raster, b: &Raster) -> f64 {
    assert_eq!((a.w, a.h), (b.w, b.h), "ssim: sizes differ");
    let (w, h) = (a.w as usize, a.h as usize);
    let (x, y) = (luma(a), luma(b));
    let prod =
        |p: &[f32], q: &[f32]| -> Vec<f32> { p.par_iter().zip(q).map(|(a, b)| a * b).collect() };
    let mx = blur(&x, w, h);
    let my = blur(&y, w, h);
    let sxx = blur(&prod(&x, &x), w, h);
    let syy = blur(&prod(&y, &y), w, h);
    let sxy = blur(&prod(&x, &y), w, h);
    const C1: f32 = 0.01 * 0.01;
    const C2: f32 = 0.03 * 0.03;
    let sum: f64 = (0..x.len())
        .into_par_iter()
        .map(|i| {
            let (ux, uy) = (mx[i], my[i]);
            let vx = sxx[i] - ux * ux;
            let vy = syy[i] - uy * uy;
            let cxy = sxy[i] - ux * uy;
            (((2.0 * ux * uy + C1) * (2.0 * cxy + C2))
                / ((ux * ux + uy * uy + C1) * (vx + vy + C2))) as f64
        })
        .sum();
    sum / x.len() as f64
}

/// PSNR (dB) on 8-bit sRGB composited over white.
pub fn psnr(a: &Raster, b: &Raster) -> f64 {
    assert_eq!((a.w, a.h), (b.w, b.h), "psnr: sizes differ");
    let se: f64 =
        a.px.par_iter()
            .zip(&b.px)
            .map(|(&p, &q)| {
                let (p, q) = (
                    over_white(p).map(linear_to_srgb_f),
                    over_white(q).map(linear_to_srgb_f),
                );
                (0..3)
                    .map(|i| ((p[i] - q[i]) as f64 * 255.0).powi(2))
                    .sum::<f64>()
            })
            .sum();
    let mse = se / (a.len() * 3) as f64;
    if mse <= 1e-10 {
        99.0
    } else {
        (10.0 * (255.0f64.powi(2) / mse).log10()).min(99.0)
    }
}

/// Mean OKLab ΔE ×100 over white.
pub fn mean_delta_e(a: &Raster, b: &Raster) -> f64 {
    assert_eq!((a.w, a.h), (b.w, b.h), "delta_e: sizes differ");
    let s: f64 =
        a.px.par_iter()
            .zip(&b.px)
            .map(|(&p, &q)| {
                delta_e(
                    linear_to_oklab(over_white(p)),
                    linear_to_oklab(over_white(q)),
                ) as f64
            })
            .sum();
    s / a.len().max(1) as f64
}

/// Share of the image, in %, lying inside a wrongly coloured area: ΔE averaged over the SSIM
/// window above 4 (twice the just-noticeable difference). Edges placed a pixel off do not count; a lost or recoloured shape does,
/// even when it moves the image-wide means very little.
pub fn wrong_area(a: &Raster, b: &Raster) -> f64 {
    assert_eq!((a.w, a.h), (b.w, b.h), "wrong_area: sizes differ");
    let de: Vec<f32> =
        a.px.par_iter()
            .zip(&b.px)
            .map(|(&p, &q)| {
                delta_e(
                    linear_to_oklab(over_white(p)),
                    linear_to_oklab(over_white(q)),
                )
            })
            .collect();
    let bad = blur(&de, a.w as usize, a.h as usize)
        .iter()
        .filter(|&&v| v > 4.0)
        .count();
    100.0 * bad as f64 / a.len().max(1) as f64
}

/// All three measures of `doc` against `src` (rendered at source size).
pub fn fidelity(src: &Raster, doc: &VectorDoc) -> Fidelity {
    let r = render_raster(doc, None);
    Fidelity {
        ssim: ssim(src, &r),
        psnr: psnr(src, &r),
        delta_e: mean_delta_e(src, &r),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_is_perfect() {
        let bytes: Vec<u8> = (0..32 * 32)
            .flat_map(|i| [(i % 256) as u8, (i / 4 % 256) as u8, 9, 255])
            .collect();
        let r = Raster::from_rgba8(32, 32, &bytes);
        assert!((ssim(&r, &r) - 1.0).abs() < 1e-6);
        assert_eq!(psnr(&r, &r), 99.0);
        assert!(mean_delta_e(&r, &r) < 1e-6);
    }

    #[test]
    fn different_is_worse() {
        let a = Raster::filled(16, 16, [0, 0, 0, 255]);
        let mut b = a.clone();
        for p in b.px.iter_mut().step_by(3) {
            *p = [1.0, 1.0, 1.0, 1.0];
        }
        assert!(ssim(&a, &b) < 0.9);
        assert!(psnr(&a, &b) < 10.0);
    }
}
