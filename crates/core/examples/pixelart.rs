//! `cargo run --release --example pixelart [-- <image>]`
//! Pixel-art mode: (re)writes the corpus sprite `corpus/gen/pixel_sprite.png`, vectorises it (or
//! `<image>`), writes `.tmp/pixelart/<name>.svg` and `<name>.png` (source | result, ×12), then times
//! 64×64 and 256×256 inputs.

use std::path::{Path, PathBuf};
use std::time::Instant;
use vectorr_core::{Raster, Settings, VectorDoc, export::svg, pixelart, render};

/// 24×24 mushroom, 8 colours, no anti-aliasing.
const SPRITE: [&str; 24] = [
    "........................",
    ".........KKKKKK.........",
    ".......KKRRRRRRKK.......",
    "......KRRWWRRRRRRK......",
    ".....KRRWWWWRRRWWRK.....",
    "....KRRRWWWWRRRWWWRK....",
    "....KRRRRWWRRRRRWRRK....",
    "...KRRRRRRRRRRRRRRRRK...",
    "...KRWWRRRRRRWWWRRRRK...",
    "..KRWWWWRRRRWWWWWRRRrK..",
    "..KRRWWRRRRRRWWWRRRrrK..",
    "..KrRRRRRRRRRRRRRRrrrK..",
    "..KrrrRRRRRRRRRRRrrrrK..",
    "...KKrrrrrrrrrrrrrrKK...",
    ".....KKKKKKKKKKKKKK.....",
    "......KSSSSSSSSSSK......",
    "......KSSESSSSESSK......",
    "......KSSESSSSESsK......",
    "......KSPSSSSSSPsK......",
    "......KSSSSKKSSSsK......",
    "......KSSSSSSSSssK......",
    ".......KsSSSSSSsK.......",
    "........KKKKKKKK........",
    "........................",
];

fn colour(c: char) -> [u8; 4] {
    match c {
        'K' => [44, 26, 38, 255],
        'R' => [214, 48, 49, 255],
        'r' => [150, 30, 44, 255],
        'W' => [250, 244, 232, 255],
        'S' => [238, 214, 170, 255],
        's' => [196, 160, 120, 255],
        'E' => [30, 34, 70, 255],
        'P' => [240, 140, 150, 255],
        _ => [0, 0, 0, 0],
    }
}

/// The sprite tiled over `n`×`n` pixels.
fn tiled(n: u32) -> Raster {
    let mut bytes = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        let row = SPRITE[(y % 24) as usize].as_bytes();
        for x in 0..n {
            bytes.extend_from_slice(&colour(row[(x % 24) as usize] as char));
        }
    }
    Raster::from_rgba8(n, n, &bytes)
}

/// Source (nearest neighbour) | vector result, both ×`k`, over a light grey.
fn preview(src: &Raster, doc: &VectorDoc, k: u32, out: &Path) {
    let bg = [235, 235, 235, 255];
    let pm = render::render(doc, k as f32, Some(bg));
    let (w, h) = (src.w * k, src.h * k);
    let mut img = image::RgbaImage::new(w * 2 + k, h);
    let rgba = src.to_rgba8();
    for y in 0..h {
        for x in 0..w {
            let i = (((y / k) * src.w + x / k) * 4) as usize;
            let a = rgba[i + 3] as u32;
            let c = [0, 1, 2]
                .map(|j| ((rgba[i + j] as u32 * a + bg[j] as u32 * (255 - a)) / 255) as u8);
            img.put_pixel(x, y, image::Rgba([c[0], c[1], c[2], 255]));
            let p = pm.pixel(x, y).expect("in range").demultiply();
            img.put_pixel(
                w + k + x,
                y,
                image::Rgba([p.red(), p.green(), p.blue(), 255]),
            );
        }
    }
    img.save(out).expect("write preview");
}

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = root.join(".tmp/pixelart");
    std::fs::create_dir_all(&out).expect("create .tmp/pixelart");
    let sprite = tiled(24);
    let sprite_png = root.join("corpus/gen/pixel_sprite.png");
    image::RgbaImage::from_raw(24, 24, sprite.to_rgba8())
        .expect("sprite buffer")
        .save(&sprite_png)
        .expect("write corpus sprite");

    let (src, name) = match std::env::args().nth(1) {
        Some(p) => {
            let bytes = std::fs::read(&p).expect("read input");
            let stem = Path::new(&p)
                .file_stem()
                .map_or("input".into(), |s| s.to_string_lossy().into_owned());
            (vectorr_core::decode(&bytes, None).expect("decode"), stem)
        }
        None => (sprite, "pixel_sprite".to_string()),
    };
    let s = Settings::default();
    let doc = pixelart::vectorize(&src, &s).expect("vectorize");
    std::fs::write(out.join(format!("{name}.svg")), svg::write(&doc, true)).expect("write svg");
    preview(&src, &doc, 12, &out.join(format!("{name}.png")));
    println!(
        "{name} {}x{}: {} shapes, {} nodes, {} colours, {} ms",
        src.w, src.h, doc.stats.shapes, doc.stats.nodes, doc.stats.colors, doc.stats.millis
    );

    // Timings (best of 5): tiled sprite, then a worst case (6-colour noise).
    for n in [64u32, 256] {
        let tiles = tiled(n);
        let mut seed = 0x9e37_79b9u32;
        let noise: Vec<u8> = (0..n * n)
            .flat_map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                colour(b"KRrWSs"[(seed % 6) as usize] as char)
            })
            .collect();
        let noise = Raster::from_rgba8(n, n, &noise);
        for (label, img) in [("sprite", &tiles), ("noise", &noise)] {
            let mut best = f64::MAX;
            let mut nodes = 0;
            for _ in 0..5 {
                let t = Instant::now();
                let d = pixelart::vectorize(img, &s).expect("vectorize");
                best = best.min(t.elapsed().as_secs_f64() * 1000.0);
                nodes = d.stats.nodes;
            }
            println!("{n}x{n} {label}: {best:.1} ms, {nodes} nodes");
        }
    }
}
