//! Quality/speed bench: `cargo run --release --example bench [-- filter]`
//!
//! Renders every `corpus/gen/*.svg` with resvg (ground truth), adds a JPEG q=60 variant,
//! adds `corpus/real/*` images as they are, then vectorises each input with Vectorr,
//! vtracer (default config) and, when built, the old Vectorr (`../app`). Every result is
//! an SVG rasterised by resvg and compared with the input (SSIM, ΔE), so all tools are
//! measured the same way. `BENCH_GEOMETRIC=1` turns on the geometric clean-up. Writes `.tmp/bench/` (inputs, outputs) and prints a Markdown table.

use image::{ImageFormat, RgbaImage};
use resvg::{tiny_skia, usvg};
use std::path::{Path, PathBuf};
use std::time::Instant;
use vectorr_core::{Control, Raster, Session, Settings, decode, export::svg, metrics};

fn rasterize_svg(text: &str, w: u32, h: u32) -> Option<Raster> {
    let opt = usvg::Options::default();
    let tree = usvg::Tree::from_str(text, &opt).ok()?;
    let mut pm = tiny_skia::Pixmap::new(w, h)?;
    let sx = w as f32 / tree.size().width();
    let sy = h as f32 / tree.size().height();
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(sx, sy),
        &mut pm.as_mut(),
    );
    let mut bytes = Vec::with_capacity((w * h * 4) as usize);
    for p in pm.pixels() {
        let c = p.demultiply();
        bytes.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    Some(Raster::from_rgba8(w, h, &bytes))
}

fn count_nodes(text: &str) -> usize {
    let Ok(tree) = usvg::Tree::from_str(text, &usvg::Options::default()) else {
        return 0;
    };
    fn walk(g: &usvg::Group) -> usize {
        g.children()
            .iter()
            .map(|n| match n {
                usvg::Node::Group(g) => walk(g),
                usvg::Node::Path(p) => p.data().segments().count(),
                _ => 0,
            })
            .sum()
    }
    walk(tree.root())
}

struct Row {
    image: String,
    tool: &'static str,
    ms: f64,
    ssim: f64,
    de: f64,
    bad: f64,
    nodes: usize,
    bytes: usize,
}

fn measure(
    image: &str,
    tool: &'static str,
    src: &Raster,
    svg_text: Option<String>,
    ms: f64,
) -> Row {
    let Some(text) = svg_text else {
        return Row {
            image: image.into(),
            tool,
            ms,
            ssim: f64::NAN,
            de: f64::NAN,
            bad: f64::NAN,
            nodes: 0,
            bytes: 0,
        };
    };
    let r = rasterize_svg(&text, src.w, src.h);
    let (ssim, de, bad) = r.map_or((f64::NAN, f64::NAN, f64::NAN), |r| {
        (
            metrics::ssim(src, &r),
            metrics::mean_delta_e(src, &r),
            metrics::wrong_area(src, &r),
        )
    });
    Row {
        image: image.into(),
        tool,
        ms,
        ssim,
        de,
        bad,
        nodes: count_nodes(&text),
        bytes: text.len(),
    }
}

fn main() {
    let filter = std::env::args().nth(1).unwrap_or_default();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = root.join(".tmp/bench");
    std::fs::create_dir_all(&out).unwrap();

    // Inputs: (name, path of a PNG/JPEG on disk)
    let mut inputs: Vec<(String, PathBuf)> = Vec::new();
    let mut svgs: Vec<PathBuf> = std::fs::read_dir(root.join("corpus/gen"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    svgs.sort();
    for p in svgs
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "svg"))
    {
        let name = p.file_stem().unwrap().to_string_lossy().to_string();
        let text = std::fs::read_to_string(&p).unwrap();
        let tree = usvg::Tree::from_str(&text, &usvg::Options::default()).unwrap();
        let (w, h) = (tree.size().width() as u32, tree.size().height() as u32);
        let r = rasterize_svg(&text, w, h).unwrap();
        let img = RgbaImage::from_raw(w, h, r.to_rgba8()).unwrap();
        let png = out.join(format!("{name}.png"));
        img.save_with_format(&png, ImageFormat::Png).unwrap();
        inputs.push((name.clone(), png));
        if !name.starts_with("transparent") {
            let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
            let jpg = out.join(format!("{name}_jpg.jpg"));
            let mut f = std::fs::File::create(&jpg).unwrap();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut f, 60)
                .encode_image(&rgb)
                .unwrap();
            inputs.push((format!("{name}_jpg"), jpg));
        }
    }
    if let Ok(rd) = std::fs::read_dir(root.join("corpus/real")) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file() && p.extension().is_some_and(|x| x != "md") {
                inputs.push((p.file_stem().unwrap().to_string_lossy().to_string(), p));
            }
        }
    }
    let old_exe = root.join("../app/target/debug/vectorr.exe");

    let mut rows = Vec::new();
    for (name, path) in inputs.iter().filter(|(n, _)| n.contains(&filter)) {
        let bytes = std::fs::read(path).unwrap();
        let src = decode(&bytes, None).unwrap();

        // Vectorr
        let t = Instant::now();
        let settings = Settings {
            geometric: std::env::var_os("BENCH_GEOMETRIC").is_some(),
            ..Settings::default()
        };
        let doc = Session::new(src.clone())
            .run(&settings, &Control::default())
            .unwrap();
        let text = svg::write(&doc, true);
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        std::fs::write(out.join(format!("{name}.vectorr.svg")), &text).unwrap();
        rows.push(measure(name, "vectorr", &src, Some(text), ms));

        // vtracer
        let rgba = src.to_rgba8();
        let ci = vtracer::ColorImage {
            pixels: rgba,
            width: src.w as usize,
            height: src.h as usize,
        };
        let t = Instant::now();
        let vt = vtracer::Config::default()
            .build()
            .ok()
            .and_then(|p| p.to_svg(&ci).ok());
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        if let Some(v) = &vt {
            std::fs::write(out.join(format!("{name}.vtracer.svg")), v).unwrap();
        }
        rows.push(measure(name, "vtracer", &src, vt, ms));

        // Old Vectorr (process start included)
        if old_exe.exists() {
            let o = out.join(format!("{name}.old.svg"));
            let t = Instant::now();
            let ok = std::process::Command::new(&old_exe)
                .arg("--convert")
                .arg(path)
                .arg(&o)
                .output()
                .is_ok_and(|r| r.status.success());
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            let text = ok.then(|| std::fs::read_to_string(&o).ok()).flatten();
            rows.push(measure(name, "ancien", &src, text, ms));
        }
    }

    println!("| image | outil | ms | SSIM | ΔE | faux % | nœuds | octets |");
    println!("|---|---|---:|---:|---:|---:|---:|---:|");
    for r in &rows {
        println!(
            "| {} | {} | {:.0} | {:.4} | {:.2} | {:.2} | {} | {} |",
            r.image, r.tool, r.ms, r.ssim, r.de, r.bad, r.nodes, r.bytes
        );
    }
    println!();
    println!("| outil | SSIM moyen | ΔE moyen | faux % moyen | nœuds total | ms total |");
    println!("|---|---:|---:|---:|---:|---:|");
    for tool in ["vectorr", "vtracer", "ancien"] {
        let v: Vec<&Row> = rows
            .iter()
            .filter(|r| r.tool == tool && r.ssim.is_finite())
            .collect();
        if v.is_empty() {
            continue;
        }
        let n = v.len() as f64;
        println!(
            "| {tool} | {:.4} | {:.2} | {:.2} | {} | {:.0} |",
            v.iter().map(|r| r.ssim).sum::<f64>() / n,
            v.iter().map(|r| r.de).sum::<f64>() / n,
            v.iter().map(|r| r.bad).sum::<f64>() / n,
            v.iter().map(|r| r.nodes).sum::<usize>(),
            v.iter().map(|r| r.ms).sum::<f64>()
        );
    }
}
