//! `cargo run --release --example convert -- <image> <out.svg> [detail] [smoothness] [corners] [cut] [geo] [nograd]`
//! Vectorises one image and prints timing and fidelity.

use vectorr_core::{Control, Session, Settings, decode, export::svg, fidelity};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 {
        eprintln!("usage: convert <image> <out.svg> [detail] [smoothness] [corners]");
        std::process::exit(2);
    }
    // With the `tune` feature: TUNE="name=value,name=value" overrides tuning constants.
    #[cfg(feature = "tune")]
    if let Ok(t) = std::env::var("TUNE") {
        for kv in t.split(',').filter(|s| !s.is_empty()) {
            let (k, v) = kv.split_once('=').expect("name=value");
            vectorr_core::tune::set_tune(k, Some(v.parse().expect("number")));
        }
    }
    let bytes = std::fs::read(&a[1]).expect("read input");
    let src = decode(&bytes, None).expect("decode");
    let mut s = Settings::default();
    let arg = |i: usize, d: f32| a.get(i).and_then(|v| v.parse().ok()).unwrap_or(d);
    s.detail = arg(3, 0.5);
    s.smoothness = arg(4, 0.5);
    s.corners = arg(5, 0.5);
    if a.iter().skip(6).any(|v| v == "cut") {
        s.stacking = vectorr_core::Stacking::Cutouts;
    }
    s.geometric = a.iter().skip(6).any(|v| v == "geo");
    s.gradients = !a.iter().skip(6).any(|v| v == "nograd");
    let mut sess = Session::new(src.clone());
    let t0 = std::time::Instant::now();
    let ctl = Control {
        progress: Box::new(move |st| eprintln!("{:>6} ms  {st:?}", t0.elapsed().as_millis())),
        ..Default::default()
    };
    let doc = sess.run(&s, &ctl).expect("vectorize");
    let text = svg::write(&doc, true);
    std::fs::write(&a[2], &text).expect("write");
    // Side-by-side preview: source | result.
    let r = vectorr_core::render::render_raster(&doc, Some([255, 255, 255, 255]));
    let (w, h) = (src.w, src.h);
    let mut both = image::RgbaImage::new(w * 2, h);
    let flat = |px: [f32; 4]| -> [u8; 4] {
        let a = px[3];
        let c = [0, 1, 2].map(|i| vectorr_core::color::linear_to_srgb(px[i] * a + (1.0 - a)));
        [c[0], c[1], c[2], 255]
    };
    for y in 0..h {
        for x in 0..w {
            both.put_pixel(x, y, image::Rgba(flat(src.at(x, y))));
            both.put_pixel(w + x, y, image::Rgba(flat(r.at(x, y))));
        }
    }
    both.save(format!("{}.png", a[2])).expect("write png");
    let f = fidelity(&src, &doc);
    println!(
        "{}x{}: {} colours, {} shapes, {} nodes, {} bytes, {} ms | SSIM {:.4} PSNR {:.2} dB ΔE {:.2}",
        src.w,
        src.h,
        doc.stats.colors,
        doc.stats.shapes,
        doc.stats.nodes,
        text.len(),
        doc.stats.millis,
        f.ssim,
        f.psnr,
        f.delta_e
    );
}
