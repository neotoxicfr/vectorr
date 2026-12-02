//! Automatic mode on the generated corpus (PNG and JPEG q=60), and on the pixel-art sprite,
//! native and enlarged.

use resvg::{tiny_skia, usvg};
use std::path::Path;
use vectorr_core::classify::{classify, stats};
use vectorr_core::{Mode, Raster, decode};

fn render(text: &str) -> Raster {
    let tree = usvg::Tree::from_str(text, &usvg::Options::default()).unwrap();
    let (w, h) = (tree.size().width() as u32, tree.size().height() as u32);
    let mut pm = tiny_skia::Pixmap::new(w, h).unwrap();
    resvg::render(&tree, tiny_skia::Transform::identity(), &mut pm.as_mut());
    let mut bytes = Vec::with_capacity((w * h * 4) as usize);
    for p in pm.pixels() {
        let c = p.demultiply();
        bytes.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    Raster::from_rgba8(w, h, &bytes)
}

fn jpeg(r: &Raster) -> Raster {
    let rgba = r.to_rgba8();
    let rgb: Vec<u8> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| {
            let a = p[3] as u32;
            [0, 1, 2].map(|k| ((p[k] as u32 * a + 255 * (255 - a)) / 255) as u8)
        })
        .collect();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 60)
        .encode(&rgb, r.w, r.h, image::ExtendedColorType::Rgb8)
        .unwrap();
    decode(&out, None).unwrap()
}

fn expected(name: &str) -> Mode {
    match name {
        "sketch" | "text_like" | "thin_lines" => Mode::LineArt,
        "photo_synth" => Mode::Photo,
        _ => Mode::Illustration,
    }
}

#[test]
fn corpus_is_classified() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/gen");
    let mut wrong = Vec::new();
    let mut names: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .collect();
    names.sort();
    for p in names {
        let name = p.file_stem().unwrap().to_string_lossy().to_string();
        let ext = p.extension().unwrap().to_string_lossy().to_string();
        let src = if ext == "svg" {
            render(&std::fs::read_to_string(&p).unwrap())
        } else {
            decode(&std::fs::read(&p).unwrap(), None).unwrap()
        };
        let want = if ext == "png" {
            Mode::PixelArt
        } else {
            expected(&name)
        };
        let mut cases = vec![(name.clone(), src.clone())];
        if ext == "svg" {
            cases.push((format!("{name}_jpg"), jpeg(&src)));
        }
        if ext == "png" {
            let k = 5;
            let px = (0..src.h * k)
                .flat_map(|y| (0..src.w * k).map(move |x| (x / k, y / k)))
                .map(|(x, y)| src.at(x, y))
                .collect();
            cases.push((
                format!("{name}_x5"),
                Raster {
                    w: src.w * k,
                    h: src.h * k,
                    px,
                },
            ));
        }
        for (n, r) in cases {
            let got = classify(&r);
            eprintln!("{n}: {got:?} {:?}", stats(&r));
            if got != want {
                wrong.push(format!("{n}: {got:?}, expected {want:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
