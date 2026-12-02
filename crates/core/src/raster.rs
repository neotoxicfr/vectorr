//! In-memory image: linear RGB + straight alpha, f32 per channel.

use crate::color::{linear_to_oklab, linear_to_srgb, srgb_to_linear};
use rayon::prelude::*;

/// A bitmap in linear light. `px[y * w + x] = [r, g, b, a]`, alpha not premultiplied.
#[derive(Clone, Debug, PartialEq)]
pub struct Raster {
    pub w: u32,
    pub h: u32,
    pub px: Vec<[f32; 4]>,
}

impl Raster {
    /// Builds a raster from 8-bit sRGB RGBA bytes.
    pub fn from_rgba8(w: u32, h: u32, bytes: &[u8]) -> Self {
        assert_eq!(bytes.len(), w as usize * h as usize * 4, "buffer size");
        let px = bytes
            .par_chunks_exact(4)
            .map(|p| {
                [
                    srgb_to_linear(p[0]),
                    srgb_to_linear(p[1]),
                    srgb_to_linear(p[2]),
                    p[3] as f32 / 255.0,
                ]
            })
            .collect();
        Self { w, h, px }
    }

    /// A raster filled with one 8-bit sRGB colour.
    pub fn filled(w: u32, h: u32, rgba: [u8; 4]) -> Self {
        let p = [
            srgb_to_linear(rgba[0]),
            srgb_to_linear(rgba[1]),
            srgb_to_linear(rgba[2]),
            rgba[3] as f32 / 255.0,
        ];
        Self {
            w,
            h,
            px: vec![p; w as usize * h as usize],
        }
    }

    /// 8-bit sRGB RGBA bytes.
    pub fn to_rgba8(&self) -> Vec<u8> {
        self.px
            .par_iter()
            .flat_map_iter(|p| {
                [
                    linear_to_srgb(p[0]),
                    linear_to_srgb(p[1]),
                    linear_to_srgb(p[2]),
                    (p[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
                ]
            })
            .collect()
    }

    pub fn len(&self) -> usize {
        self.px.len()
    }

    pub fn is_empty(&self) -> bool {
        self.px.is_empty()
    }

    #[inline]
    pub fn at(&self, x: u32, y: u32) -> [f32; 4] {
        self.px[(y * self.w + x) as usize]
    }

    /// True when at least one pixel is not fully opaque.
    pub fn has_alpha(&self) -> bool {
        self.px.par_iter().any(|p| p[3] < 0.999)
    }

    /// OKLab + alpha per pixel, colours composited over `bg` (linear RGB).
    pub fn oklab_over(&self, bg: [f32; 3]) -> Vec<[f32; 4]> {
        self.px
            .par_iter()
            .map(|p| {
                let a = p[3].clamp(0.0, 1.0);
                let c = [0, 1, 2].map(|i| p[i] * a + bg[i] * (1.0 - a));
                let l = linear_to_oklab(c);
                [l[0], l[1], l[2], a]
            })
            .collect()
    }

    /// OKLab + alpha per pixel, colour of transparent pixels kept as is.
    pub fn oklab(&self) -> Vec<[f32; 4]> {
        self.px
            .par_iter()
            .map(|p| {
                let l = linear_to_oklab([p[0], p[1], p[2]]);
                [l[0], l[1], l[2], p[3]]
            })
            .collect()
    }

    /// Area-average downscale so that the longest side is at most `max_side`.
    /// Returns the raster unchanged when it is already small enough.
    pub fn fit_within(&self, max_side: u32) -> Raster {
        let side = self.w.max(self.h);
        if side <= max_side || max_side == 0 {
            return self.clone();
        }
        let s = max_side as f64 / side as f64;
        let nw = ((self.w as f64 * s).round() as u32).max(1);
        let nh = ((self.h as f64 * s).round() as u32).max(1);
        self.resample_area(nw, nh)
    }

    /// Exact box-filter resampling (each target pixel averages the source area it covers),
    /// premultiplied so transparent pixels do not bleed their colour.
    pub fn resample_area(&self, nw: u32, nh: u32) -> Raster {
        let (sw, sh) = (self.w as f64, self.h as f64);
        let fx = sw / nw as f64;
        let fy = sh / nh as f64;
        let px = (0..nh)
            .into_par_iter()
            .flat_map_iter(|ty| {
                let y0 = ty as f64 * fy;
                let y1 = y0 + fy;
                (0..nw).map(move |tx| {
                    let x0 = tx as f64 * fx;
                    let x1 = x0 + fx;
                    let mut acc = [0f64; 4];
                    let mut area = 0f64;
                    let mut sy = y0.floor() as u32;
                    while (sy as f64) < y1 && sy < self.h {
                        let wy = (y1.min(sy as f64 + 1.0) - y0.max(sy as f64)).max(0.0);
                        let mut sx = x0.floor() as u32;
                        while (sx as f64) < x1 && sx < self.w {
                            let wx = (x1.min(sx as f64 + 1.0) - x0.max(sx as f64)).max(0.0);
                            let wgt = wx * wy;
                            let p = self.at(sx, sy);
                            let a = p[3] as f64;
                            acc[0] += p[0] as f64 * a * wgt;
                            acc[1] += p[1] as f64 * a * wgt;
                            acc[2] += p[2] as f64 * a * wgt;
                            acc[3] += a * wgt;
                            area += wgt;
                            sx += 1;
                        }
                        sy += 1;
                    }
                    if acc[3] <= 1e-12 {
                        [0.0, 0.0, 0.0, 0.0]
                    } else {
                        [
                            (acc[0] / acc[3]) as f32,
                            (acc[1] / acc[3]) as f32,
                            (acc[2] / acc[3]) as f32,
                            (acc[3] / area) as f32,
                        ]
                    }
                })
            })
            .collect();
        Raster { w: nw, h: nh, px }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba8_round_trip() {
        let bytes: Vec<u8> = (0..=255u8).flat_map(|v| [v, 255 - v, v / 2, v]).collect();
        let r = Raster::from_rgba8(16, 16, &bytes);
        assert_eq!(r.to_rgba8(), bytes);
    }

    #[test]
    fn downscale_keeps_flat_colour_and_ignores_transparent_colour() {
        let mut r = Raster::filled(10, 10, [200, 30, 60, 255]);
        r.px[0] = [1.0, 1.0, 1.0, 0.0];
        let s = r.fit_within(5);
        assert_eq!((s.w, s.h), (5, 5));
        let b = s.to_rgba8();
        assert_eq!(&b[0..3], &[200, 30, 60]);
        assert_eq!(b[3], 191);
        assert_eq!(&b[4..8], &[200, 30, 60, 255]);
    }
}
