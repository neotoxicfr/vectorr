//! JPEG XL, PSD, AVIF and HEIC/HEIF, all through pure-Rust decoders (no system library).

use super::{MAX_BYTES, PIXEL_BYTES, check_size};
use crate::Error;
use crate::color::srgb_to_linear_f;
use crate::raster::Raster;
use jxl_oxide::{EnumColourEncoding, JxlImage, RenderingIntent};
use rayon::prelude::*;
use std::io::Cursor;

fn dec(e: impl std::fmt::Display) -> Error {
    Error::Decode(e.to_string())
}

/// JPEG XL: first frame, colours converted to sRGB (embedded ICC profiles included).
pub fn jxl(bytes: &[u8]) -> Result<Raster, Error> {
    let mut img = JxlImage::builder().read(Cursor::new(bytes)).map_err(dec)?;
    check_size(img.width() as u64, img.height() as u64)?;
    img.request_color_encoding(EnumColourEncoding::srgb(RenderingIntent::Relative));
    if img.num_loaded_keyframes() == 0 {
        return Err(Error::Decode("JPEG XL: no complete frame".into()));
    }
    let render = img.render_frame(0).map_err(dec)?;
    let mut stream = render.stream();
    let (w, h, ch) = (
        stream.width() as usize,
        stream.height() as usize,
        stream.channels() as usize,
    );
    check_size(w as u64, h as u64)?;
    if !(1..=4).contains(&ch) {
        return Err(Error::Unsupported(format!("JPEG XL with {ch} channels")));
    }
    let mut buf = vec![0f32; w * h * ch];
    if stream.write_to_buffer(&mut buf) != buf.len() {
        return Err(Error::Decode("JPEG XL: truncated image".into()));
    }
    let px = buf
        .par_chunks_exact(ch)
        .map(|p| {
            let (rgb, a) = match ch {
                1 => ([p[0]; 3], 1.0),
                2 => ([p[0]; 3], p[1]),
                3 => ([p[0], p[1], p[2]], 1.0),
                _ => ([p[0], p[1], p[2]], p[3]),
            };
            [
                srgb_to_linear_f(rgb[0].clamp(0.0, 1.0)),
                srgb_to_linear_f(rgb[1].clamp(0.0, 1.0)),
                srgb_to_linear_f(rgb[2].clamp(0.0, 1.0)),
                a.clamp(0.0, 1.0),
            ]
        })
        .collect();
    Ok(Raster {
        w: w as u32,
        h: h as u32,
        px,
    })
}

/// PSD: the flattened composite stored in the file, 8-bit RGB or grayscale (with alpha when
/// present). Other depths and colour modes are refused: the `psd` crate reads every
/// composite as 8-bit RGB, so accepting them would give garbage.
pub fn psd(bytes: &[u8]) -> Result<Raster, Error> {
    if bytes.len() < 26 {
        return Err(Error::Decode("PSD: truncated header".into()));
    }
    let be16 = |i: usize| u16::from_be_bytes([bytes[i], bytes[i + 1]]);
    let be32 = |i: usize| u32::from_be_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
    let (version, h, w, depth, mode) = (be16(4), be32(14), be32(18), be16(22), be16(24));
    if version != 1 {
        return Err(Error::Unsupported("PSB (large document format)".into()));
    }
    check_size(w as u64, h as u64)?;
    if depth != 8 {
        return Err(Error::Unsupported(format!(
            "PSD at {depth} bits per channel"
        )));
    }
    if mode != 1 && mode != 3 {
        let name = match mode {
            0 => "bitmap",
            2 => "indexed",
            4 => "CMYK",
            7 => "multichannel",
            8 => "duotone",
            9 => "Lab",
            _ => "unknown",
        };
        return Err(Error::Unsupported(format!("PSD colour mode {name}")));
    }
    let psd = ::psd::Psd::from_bytes(bytes).map_err(dec)?;
    let rgba = psd.rgba();
    if rgba.len() != w as usize * h as usize * 4 {
        return Err(Error::Decode("PSD: unexpected pixel data size".into()));
    }
    Ok(Raster::from_rgba8(w, h, &rgba))
}

/// AVIF and HEIC/HEIF: primary image, colours converted to sRGB (ICC profile or `nclx`
/// when it can be, otherwise left as coded), alpha kept, up to 16 bits per sample.
pub fn heif(bytes: &[u8]) -> Result<Raster, Error> {
    let info = heifer::read_info(bytes).map_err(heif_err)?;
    check_size(info.width as u64, info.height as u64)?;
    let opts = heifer::Options::new()
        .with_max_pixels(MAX_BYTES / PIXEL_BYTES - 1)
        .with_fallback_to_coded_color(true);
    let img = heifer::decode_srgb_with_options(bytes, &opts).map_err(heif_err)?;
    check_size(img.width as u64, img.height as u64)?;
    if img.data.len() != img.width as usize * img.height as usize * 4 {
        return Err(Error::Decode("HEIF: unexpected pixel data size".into()));
    }
    let max = img.max_value() as f32;
    let px = img
        .data
        .par_chunks_exact(4)
        .map(|p| {
            [
                srgb_to_linear_f((p[0] as f32 / max).min(1.0)),
                srgb_to_linear_f((p[1] as f32 / max).min(1.0)),
                srgb_to_linear_f((p[2] as f32 / max).min(1.0)),
                (p[3] as f32 / max).min(1.0),
            ]
        })
        .collect();
    Ok(Raster {
        w: img.width,
        h: img.height,
        px,
    })
}

fn heif_err(e: heifer::Error) -> Error {
    match e {
        heifer::Error::Unsupported(m) => Error::Unsupported(format!("HEIF/AVIF: {m}")),
        e => Error::Decode(e.to_string()),
    }
}
