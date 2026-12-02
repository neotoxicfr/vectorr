//! Raster outputs: PNG, JPEG, WebP (lossless), TIFF, BMP.

use super::{ExportOptions, Format};
use crate::{Error, VectorDoc, render};
use image::{ExtendedColorType, ImageEncoder, codecs};
use std::io::Cursor;

pub fn write(doc: &VectorDoc, f: Format, o: &ExportOptions) -> Result<Vec<u8>, Error> {
    // JPEG has no alpha: flatten on the background, white by default.
    let bg = if f == Format::Jpg {
        Some(o.background.unwrap_or([255, 255, 255, 255]))
    } else {
        o.background
    };
    let pm = render::render(doc, o.scale as f32, bg);
    let (w, h) = (pm.width(), pm.height());
    let mut rgba = Vec::with_capacity(pm.data().len());
    for p in pm.pixels() {
        let c = p.demultiply();
        rgba.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    let err = |e: image::ImageError| Error::Export(e.to_string());
    let mut out = Vec::new();
    match f {
        Format::Png => codecs::png::PngEncoder::new(&mut out)
            .write_image(&rgba, w, h, ExtendedColorType::Rgba8)
            .map_err(err)?,
        Format::Jpg => {
            let rgb: Vec<u8> = rgba
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|p| [p[0], p[1], p[2]])
                .collect();
            codecs::jpeg::JpegEncoder::new_with_quality(&mut out, o.jpeg_quality.clamp(1, 100))
                .write_image(&rgb, w, h, ExtendedColorType::Rgb8)
                .map_err(err)?
        }
        Format::Webp => codecs::webp::WebPEncoder::new_lossless(&mut out)
            .write_image(&rgba, w, h, ExtendedColorType::Rgba8)
            .map_err(err)?,
        Format::Tiff => codecs::tiff::TiffEncoder::new(Cursor::new(&mut out))
            .write_image(&rgba, w, h, ExtendedColorType::Rgba8)
            .map_err(err)?,
        Format::Bmp => codecs::bmp::BmpEncoder::new(&mut out)
            .write_image(&rgba, w, h, ExtendedColorType::Rgba8)
            .map_err(err)?,
        _ => return Err(Error::Unsupported("not an image format".into())),
    }
    Ok(out)
}
