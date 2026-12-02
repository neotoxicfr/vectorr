//! Colour spaces: sRGB (8-bit, gamma), linear RGB (f32) and OKLab.
//!
//! The engine measures colour differences in OKLab (Björn Ottosson, 2020), which is
//! close to perceptually uniform and cheap to compute. `delta_e` is the Euclidean
//! OKLab distance scaled by 100 so that 1.0 is roughly a just-noticeable difference.

use std::sync::OnceLock;

/// sRGB-encoded component (0..=255) to linear light (0..=1).
pub fn srgb_to_linear(c: u8) -> f32 {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut t = [0.0; 256];
        for (i, v) in t.iter_mut().enumerate() {
            *v = srgb_to_linear_f(i as f32 / 255.0);
        }
        t
    })[c as usize]
}

/// sRGB-encoded component (0..=1) to linear light.
pub fn srgb_to_linear_f(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Linear light (0..=1) to sRGB-encoded component (0..=1).
pub fn linear_to_srgb_f(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// Linear light to an 8-bit sRGB component (rounded): a binary search among the 255 linear
/// values halfway between consecutive codes, instead of a power per call.
pub fn linear_to_srgb(c: f32) -> u8 {
    static CUTS: OnceLock<[f32; 255]> = OnceLock::new();
    let cuts = CUTS.get_or_init(|| {
        let mut t = [0.0; 255];
        for (k, v) in t.iter_mut().enumerate() {
            *v = srgb_to_linear_f((k as f32 + 0.5) / 255.0);
        }
        t
    });
    // Number of cuts at or below c (NaN gives 0).
    cuts.partition_point(|&t| t <= c) as u8
}

/// Linear RGB to OKLab.
pub fn linear_to_oklab([r, g, b]: [f32; 3]) -> [f32; 3] {
    let l = 0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b;
    let m = 0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b;
    let s = 0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b;
    let (l, m, s) = (l.max(0.0).cbrt(), m.max(0.0).cbrt(), s.max(0.0).cbrt());
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

/// OKLab to linear RGB (not clamped).
pub fn oklab_to_linear([l, a, b]: [f32; 3]) -> [f32; 3] {
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;
    let (l, m, s) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    [
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s,
        -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    ]
}

/// 8-bit sRGB to OKLab.
pub fn srgb8_to_oklab([r, g, b]: [u8; 3]) -> [f32; 3] {
    linear_to_oklab([srgb_to_linear(r), srgb_to_linear(g), srgb_to_linear(b)])
}

/// OKLab to 8-bit sRGB (clamped).
pub fn oklab_to_srgb8(lab: [f32; 3]) -> [u8; 3] {
    oklab_to_linear(lab).map(linear_to_srgb)
}

/// Squared OKLab distance (no scaling).
#[inline]
pub fn dist2(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (d0, d1, d2) = (a[0] - b[0], a[1] - b[1], a[2] - b[2]);
    d0 * d0 + d1 * d1 + d2 * d2
}

/// Perceptual difference: OKLab distance × 100.
#[inline]
pub fn delta_e(a: [f32; 3], b: [f32; 3]) -> f32 {
    dist2(a, b).sqrt() * 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_conversion_matches_the_formula() {
        for k in 0..=255u8 {
            assert_eq!(linear_to_srgb(srgb_to_linear(k)), k);
        }
        for i in 0..=1_200_000 {
            let c = -0.1 + i as f32 * 1e-6;
            let want = (linear_to_srgb_f(c) * 255.0 + 0.5) as u8;
            let got = linear_to_srgb(c);
            // Exactly on a cut, the two roundings may differ by one code.
            if got != want {
                let k = got.max(want) as f32 - 0.5;
                assert!(
                    (srgb_to_linear_f(k / 255.0) - c).abs() < 1e-6,
                    "{c}: {got} vs {want}"
                );
            }
        }
        assert_eq!(linear_to_srgb(f32::NAN), 0);
    }

    #[test]
    fn oklab_round_trip() {
        for r in (0..=255).step_by(15) {
            for g in (0..=255).step_by(17) {
                for b in (0..=255).step_by(51) {
                    let lin = [r, g, b].map(srgb_to_linear);
                    let back = oklab_to_linear(linear_to_oklab(lin));
                    for i in 0..3 {
                        assert!((lin[i] - back[i]).abs() < 1e-4, "{r} {g} {b}");
                    }
                }
            }
        }
    }

    #[test]
    fn white_is_l1() {
        let w = srgb8_to_oklab([255, 255, 255]);
        assert!((w[0] - 1.0).abs() < 1e-3 && w[1].abs() < 1e-3 && w[2].abs() < 1e-3);
        assert_eq!(oklab_to_srgb8(w), [255, 255, 255]);
    }

    #[test]
    fn srgb_round_trip_8bit() {
        for c in 0..=255u8 {
            assert_eq!(linear_to_srgb(srgb_to_linear(c)), c);
        }
    }
}
