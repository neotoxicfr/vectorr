//! Where does the error live? `cargo run --release --example diag [-- filter]`
//! For every bench input (`.tmp/bench/*.png|jpg`): SSIM as is, then the SSIM ceiling if the
//! pixels near an edge of the source were exact (what edge refinement can win at most), and
//! if the pixels away from edges were exact (colours, noise). Run the bench first.
//!
//! Environment: `DIAG_OFF=1` / `DIAG_BEST=1` refinement off / best; `DIAG_PNG=1` writes
//! `.tmp/diag_<image>.png` (source | result | error ×4); `DIAG_CMP=1` writes
//! `.tmp/cmp_<image>.png`, where refinement made the error larger (red) or smaller (green);
//! with the `tune` feature, `TUNE="name=value,…"` overrides tuning constants.

use vectorr_core::{Control, Raster, Session, Settings, decode, metrics, render};

fn luma(p: [f32; 4]) -> f32 {
    let a = p[3];
    0.2126 * (p[0] * a + 1.0 - a) + 0.7152 * (p[1] * a + 1.0 - a) + 0.0722 * (p[2] * a + 1.0 - a)
}

fn main() {
    let filter = std::env::args().nth(1).unwrap_or_default();
    #[cfg(feature = "tune")]
    if let Ok(t) = std::env::var("TUNE") {
        for kv in t.split(',').filter(|s| !s.is_empty()) {
            let (k, v) = kv.split_once('=').expect("name=value");
            vectorr_core::tune::set_tune(k, Some(v.parse().expect("number")));
        }
    }
    let mut files: Vec<_> = std::fs::read_dir(".tmp/bench")
        .expect("bench dir")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            let n = p.file_name().unwrap().to_string_lossy().to_string();
            (n.ends_with(".png") || n.ends_with(".jpg"))
                && n.matches('.').count() == 1
                && n.contains(&filter)
        })
        .collect();
    files.sort();
    println!("| image | SSIM | edges exact | rest exact | edge px % |");
    println!("|---|---:|---:|---:|---:|");
    for f in files {
        let src = decode(&std::fs::read(&f).unwrap(), None).unwrap();
        let mut sess = Session::new(src.clone());
        let mut st = Settings::default();
        if std::env::var("DIAG_OFF").is_ok() {
            st.refine = vectorr_core::Refine::Off;
        }
        if std::env::var("DIAG_BEST").is_ok() {
            st.refine = vectorr_core::Refine::Best;
        }
        let doc = sess.run(&st, &Control::default()).unwrap();
        let r = render::render_raster(&doc, None);
        let (w, h) = (src.w as usize, src.h as usize);
        let l: Vec<f32> = src.px.iter().map(|&p| luma(p)).collect();
        if std::env::var("DIAG_CMP").is_ok() {
            // Where refinement made it worse (red) or better (green), and the worst spots.
            st.refine = vectorr_core::Refine::Off;
            let off = render::render_raster(&sess.run(&st, &Control::default()).unwrap(), None);
            let mut im = image::RgbImage::new(src.w, src.h);
            let mut worst: Vec<(f32, usize)> = Vec::new();
            for i in 0..w * h {
                let d = (luma(r.px[i]) - l[i]).abs() - (luma(off.px[i]) - l[i]).abs();
                let e = (d.abs() * 4.0 * 255.0).min(255.0) as u8;
                let c = if d > 0.0 { [e, 0, 0] } else { [0, e, 0] };
                im.put_pixel((i % w) as u32, (i / w) as u32, image::Rgb(c));
                worst.push((d, i));
            }
            worst.sort_by(|a, b| b.0.total_cmp(&a.0));
            let name = f.file_stem().unwrap().to_string_lossy().to_string();
            im.save(format!(".tmp/cmp_{name}.png")).unwrap();
            let tot: f32 = worst.iter().map(|x| x.0).sum();
            let pos: f32 = worst.iter().filter(|x| x.0 > 0.0).map(|x| x.0).sum();
            eprintln!(
                "{name}: net {tot:.2} worse {pos:.2}; worst at {:?}",
                worst[..8]
                    .iter()
                    .map(|&(d, i)| (i % w, i / w, (d * 100.0).round()))
                    .collect::<Vec<_>>()
            );
        }
        // Edge band: a 4-neighbour luma step > 0.06 within 1 pixel.
        let mut step = vec![false; w * h];
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let d = |j: usize| (l[i] - l[j]).abs() > 0.06;
                if (x + 1 < w && d(i + 1)) || (y + 1 < h && d(i + w)) {
                    step[i] = true;
                    if x + 1 < w {
                        step[i + 1] = true;
                    }
                    if y + 1 < h {
                        step[i + w] = true;
                    }
                }
            }
        }
        let mut band = step.clone();
        for y in 0..h {
            for x in 0..w {
                if step[y * w + x] {
                    for (dx, dy) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1)] {
                        let (a, b) = (x as i32 + dx, y as i32 + dy);
                        if a >= 0 && b >= 0 && (a as usize) < w && (b as usize) < h {
                            band[b as usize * w + a as usize] = true;
                        }
                    }
                }
            }
        }
        let mix = |edges: bool| -> Raster {
            let mut m = r.clone();
            for i in 0..w * h {
                if band[i] == edges {
                    m.px[i] = src.px[i];
                }
            }
            m
        };
        if std::env::var("DIAG_PNG").is_ok() {
            // Source | render | error ×4, grey.
            let mut im = image::RgbImage::new(src.w * 3, src.h);
            for y in 0..h {
                for x in 0..w {
                    let i = y * w + x;
                    let (a, b) = (l[i], luma(r.px[i]));
                    let g = vectorr_core::color::linear_to_srgb;
                    let e = ((a - b).abs() * 4.0 * 255.0).min(255.0) as u8;
                    im.put_pixel(x as u32, y as u32, image::Rgb([g(a); 3]));
                    im.put_pixel((w + x) as u32, y as u32, image::Rgb([g(b); 3]));
                    let c = if b > a { [e, 0, 0] } else { [0, e, 0] };
                    im.put_pixel((2 * w + x) as u32, y as u32, image::Rgb(c));
                }
            }
            let name = f.file_stem().unwrap().to_string_lossy().to_string();
            im.save(format!(".tmp/diag_{name}.png")).unwrap();
        }
        let s0 = metrics::ssim(&src, &r);
        let se = metrics::ssim(&src, &mix(true));
        let sr = metrics::ssim(&src, &mix(false));
        let pct = band.iter().filter(|&&b| b).count() as f64 * 100.0 / (w * h) as f64;
        println!(
            "| {} | {s0:.4} | {se:.4} | {sr:.4} | {pct:.1} |",
            f.file_stem().unwrap().to_string_lossy()
        );
    }
}
