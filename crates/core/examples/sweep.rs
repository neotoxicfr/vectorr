//! Tuning sweep: `cargo run --release --features tune --example sweep [-- [filter] [name=value…]]`
//!
//! Runs the bench inputs already written by the `bench` example (`.tmp/bench/*.png|jpg`) with
//! default settings, then again with neighbouring values of every named tuning constant
//! (`vectorr_core::tune`) whose name contains `filter`. `name=value` arguments are applied to
//! every run first (to try combinations). For each value: mean SSIM change, node count
//! change, the worst image and how many images gain or lose more than 0.0002.

use rayon::prelude::*;
use resvg::{tiny_skia, usvg};
use std::path::Path;
use vectorr_core::tune::set_tune;
use vectorr_core::{Control, Raster, Session, Settings, decode, export::svg, metrics};

/// Constant, default and the values tried.
const KNOBS: &[(&str, f64, &[f64])] = &[
    ("seg.weak_pair", 3.0, &[1.5, 2.0, 2.5, 4.0, 6.0]),
    ("seg.pure", 1.0, &[0.5, 0.75, 1.5, 2.0]),
    ("seg.accept", 0.5, &[0.35, 0.4, 0.6, 0.7]),
    ("seg.own_max", 0.97, &[0.93, 0.95, 0.99]),
    ("seg.sharp", 2.0, &[1.5, 2.5, 3.0]),
    ("seg.sharp_pen", 3.0, &[2.0, 2.5, 4.0, 5.0]),
    ("seg.lambda", 1.0, &[0.6, 0.8, 1.25, 1.5]),
    ("seg.min_area", 1.0, &[0.5, 0.75, 1.5, 2.0]),
    ("pal.min_sep", 1.0, &[0.8, 0.9, 1.1, 1.25]),
    ("pal.min_support", 1.0, &[0.5, 0.75, 1.5, 2.0]),
    ("grad.soft", 1.0, &[0.75, 0.9, 1.1, 1.25]),
    ("grad.tol", 1.0, &[0.75, 0.9, 1.1, 1.25]),
    ("fit.tol", 1.0, &[0.8, 0.9, 1.1, 1.25]),
    ("fit.corner", 1.0, &[0.85, 0.93, 1.07, 1.15]),
    ("fit.smooth", 1.0, &[0.6, 0.8, 1.25, 1.5]),
    ("fit.taubin_aa", 1.0, &[0.0, 2.0, 3.0]),
    ("fit.taubin_alias", 4.0, &[2.0, 3.0, 5.0, 6.0]),
    ("fit.corner_line", 0.35, &[0.25, 0.3, 0.45, 0.55]),
];

fn rasterize_svg(text: &str, w: u32, h: u32) -> Option<Raster> {
    let tree = usvg::Tree::from_str(text, &usvg::Options::default()).ok()?;
    let mut pm = tiny_skia::Pixmap::new(w, h)?;
    let (sx, sy) = (
        w as f32 / tree.size().width(),
        h as f32 / tree.size().height(),
    );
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
    usvg::Tree::from_str(text, &usvg::Options::default()).map_or(0, |t| walk(t.root()))
}

/// (SSIM, nodes) of every input.
fn run(inputs: &[(String, Raster)]) -> Vec<(f64, usize)> {
    inputs
        .par_iter()
        .map(|(name, src)| {
            let trace = std::env::var_os("SWEEP_TRACE").is_some();
            if trace {
                eprintln!("  start {name}");
            }
            let doc = Session::new(src.clone())
                .run(
                    &Settings::default(),
                    &Control {
                        progress: Box::new(move |s| {
                            if trace {
                                eprintln!("    {s:?}")
                            }
                        }),
                        ..Control::default()
                    },
                )
                .expect("run");
            let text = svg::write(&doc, true);
            let ssim = rasterize_svg(&text, src.w, src.h).map_or(0.0, |r| metrics::ssim(src, &r));
            if trace {
                eprintln!("  done {name}");
            }
            (ssim, count_nodes(&text))
        })
        .collect()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let filter = args
        .iter()
        .find(|a| !a.contains('='))
        .cloned()
        .unwrap_or_default();
    for a in args.iter().filter(|a| a.contains('=')) {
        let (k, v) = a.split_once('=').expect("name=value");
        set_tune(k, Some(v.parse().expect("number")));
        println!("fixed {k} = {v}");
    }
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.tmp/bench");
    let mut inputs: Vec<(String, Raster)> = std::fs::read_dir(&dir)
        .expect("run the bench example first")
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let n = p.file_name().unwrap().to_string_lossy();
            n.ends_with(".jpg") || (n.ends_with(".png") && !n.contains(".svg"))
        })
        .map(|p| {
            let name = p.file_stem().unwrap().to_string_lossy().to_string();
            (name, decode(&std::fs::read(&p).unwrap(), None).unwrap())
        })
        .collect();
    inputs.sort_by(|a, b| a.0.cmp(&b.0));
    let base = run(&inputs);
    let n = base.len() as f64;
    let mean = |r: &[(f64, usize)]| r.iter().map(|x| x.0).sum::<f64>() / n;
    let nodes = |r: &[(f64, usize)]| r.iter().map(|x| x.1).sum::<usize>();
    println!(
        "base: {} images, SSIM {:.5}, {} nodes",
        inputs.len(),
        mean(&base),
        nodes(&base)
    );
    if std::env::var_os("SWEEP_DUMP").is_some() {
        for ((name, _), (s, k)) in inputs.iter().zip(&base) {
            println!("img {name} {s:.5} {k}");
        }
    }
    println!("| seuil | valeur | ΔSSIM ×1e4 | Δnœuds % | pire image | +/− |");
    println!("|---|---:|---:|---:|---|---|");
    for &(name, default, values) in KNOBS.iter().filter(|k| k.0.contains(&filter)) {
        if args.iter().any(|a| a.starts_with(&format!("{name}="))) {
            continue;
        }
        for &v in values {
            eprintln!("{name} = {v}…");
            set_tune(name, Some(v));
            let r = run(&inputs);
            set_tune(name, None);
            let d: Vec<f64> = r.iter().zip(&base).map(|(a, b)| a.0 - b.0).collect();
            let (wi, wd) = d
                .iter()
                .enumerate()
                .min_by(|a, b| a.1.total_cmp(b.1))
                .map(|(i, &x)| (i, x))
                .unwrap();
            let up = d.iter().filter(|&&x| x > 2e-4).count();
            let down = d.iter().filter(|&&x| x < -2e-4).count();
            println!(
                "| {name} (déf. {default}) | {v} | {:+.1} | {:+.1} | {} {:+.4} | {up}/{down} |",
                (mean(&r) - mean(&base)) * 1e4,
                (nodes(&r) as f64 / nodes(&base) as f64 - 1.0) * 100.0,
                inputs[wi].0,
                wd
            );
        }
    }
}
