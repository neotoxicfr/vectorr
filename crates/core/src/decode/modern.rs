//! JPEG XL, PSD, AVIF and HEIC/HEIF, all in pure Rust (no system library).

use super::{MAX_BYTES, PIXEL_BYTES, check_size, unit};
use crate::Error;
use crate::color::srgb_to_linear_f;
use crate::raster::Raster;
use jxl_oxide::{EnumColourEncoding, InitializeResult, JxlImage, RenderingIntent};
use rayon::prelude::*;

fn dec(e: impl std::fmt::Display) -> Error {
    Error::Decode(e.to_string())
}

/// JPEG XL: first frame, colours converted to sRGB (embedded ICC profiles included).
pub fn jxl(bytes: &[u8], max: u64) -> Result<Raster, Error> {
    // Header first: the size is checked before the frames are fed (and decoded).
    let mut uninit = JxlImage::builder().build_uninit();
    let (mut pos, mut end) = (0, 0);
    let mut img = loop {
        end = (end + 4096).min(bytes.len());
        pos += uninit.feed_bytes(&bytes[pos..end]).map_err(dec)?;
        match uninit.try_init().map_err(dec)? {
            InitializeResult::Initialized(i) => break i,
            InitializeResult::NeedMoreData(_) if end == bytes.len() => {
                return Err(Error::Decode("JPEG XL: truncated header".into()));
            }
            InitializeResult::NeedMoreData(u) => uninit = u,
        }
    };
    check_size(img.width() as u64, img.height() as u64, max)?;
    while pos < bytes.len() {
        let n = img.feed_bytes(&bytes[pos..]).map_err(dec)?;
        if n == 0 {
            break;
        }
        pos += n;
    }
    img.finalize().map_err(dec)?;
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
    check_size(w as u64, h as u64, max)?;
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
                srgb_to_linear_f(unit(rgb[0])),
                srgb_to_linear_f(unit(rgb[1])),
                srgb_to_linear_f(unit(rgb[2])),
                unit(a),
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
/// present), read by [`psd_composite`]. Other depths and colour modes are refused rather
/// than shown garbled.
pub fn psd(bytes: &[u8], max: u64) -> Result<Raster, Error> {
    if bytes.len() < 26 {
        return Err(Error::Decode("PSD: truncated header".into()));
    }
    let be16 = |i: usize| u16::from_be_bytes([bytes[i], bytes[i + 1]]);
    let be32 = |i: usize| u32::from_be_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
    let (version, h, w, depth, mode) = (be16(4), be32(14), be32(18), be16(22), be16(24));
    if version != 1 {
        return Err(Error::Unsupported("PSB (large document format)".into()));
    }
    check_size(w as u64, h as u64, max)?;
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
    let channels = be16(12) as usize;
    let rgba = psd_composite(bytes, w as usize, h as usize, channels, mode == 3)
        .ok_or_else(|| Error::Decode("PSD: truncated or damaged image data".into()))?;
    Ok(Raster::from_rgba8(w, h, &rgba))
}

/// Reads the flattened composite at the end of a PSD: raw or PackBits planes, nothing else.
/// Every length comes from the file and is checked against it before use, and the output is
/// exactly `w × h` (a third-party parser preallocated counts read from hostile files).
/// RGB takes channels 1–3 and the 4th as alpha when there are exactly 4; grayscale takes the
/// first channel only.
fn psd_composite(b: &[u8], w: usize, h: usize, channels: usize, rgb: bool) -> Option<Vec<u8>> {
    let need = if rgb { 3 } else { 1 };
    if channels < need {
        return None;
    }
    let be32 = |i: usize| -> Option<usize> {
        Some(u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?) as usize)
    };
    // Skip the colour mode data, image resources and layer sections (each length-prefixed).
    let mut at: usize = 26;
    for _ in 0..3 {
        at = at.checked_add(4)?.checked_add(be32(at)?)?;
    }
    let comp = u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?);
    at += 2;
    let used = if rgb && channels == 4 { 4 } else { need };
    let n = w * h;
    let mut planes = vec![0u8; n * used];
    match comp {
        0 => {
            let data = b.get(at..at.checked_add(n.checked_mul(used)?)?)?;
            planes.copy_from_slice(data);
        }
        1 => {
            // One big-endian u16 byte count per row of every channel, then the packed rows.
            let counts = b.get(at..at.checked_add(channels.checked_mul(h)?.checked_mul(2)?)?)?;
            let mut src = at + counts.len();
            for row in 0..used * h {
                let len = u16::from_be_bytes([counts[2 * row], counts[2 * row + 1]]) as usize;
                let packed = b.get(src..src + len)?;
                src += len;
                unpack_bits(packed, &mut planes[row * w..(row + 1) * w])?;
            }
        }
        _ => return None,
    }
    let mut out = vec![255u8; n * 4];
    for (i, px) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let c = |k: usize| planes[k * n + i];
        let (r, g, bl) = if rgb {
            (c(0), c(1), c(2))
        } else {
            (c(0), c(0), c(0))
        };
        px[..3].copy_from_slice(&[r, g, bl]);
        if used == 4 {
            px[3] = c(3);
        }
    }
    Some(out)
}

/// PackBits: fills `out` exactly, or `None` when the row is short or overruns.
fn unpack_bits(mut p: &[u8], out: &mut [u8]) -> Option<()> {
    let mut o = 0;
    while o < out.len() {
        let (&n, rest) = p.split_first()?;
        p = rest;
        match n as i8 {
            -128 => {}
            k if k >= 0 => {
                let len = k as usize + 1;
                out.get_mut(o..o + len)?.copy_from_slice(p.get(..len)?);
                p = &p[len..];
                o += len;
            }
            k => {
                let len = 1 - k as isize;
                let (&v, rest) = p.split_first()?;
                p = rest;
                out.get_mut(o..o + len as usize)?.fill(v);
                o += len as usize;
            }
        }
    }
    Some(())
}

/// AVIF and HEIC/HEIF: primary image, colours converted to sRGB (ICC profile or `nclx`
/// when it can be, otherwise left as coded), alpha kept, up to 16 bits per sample.
pub fn heif(bytes: &[u8], max: u64) -> Result<Raster, Error> {
    let info = heifer::read_info(bytes).map_err(heif_err)?;
    check_size(info.width as u64, info.height as u64, max)?;
    let opts = heifer::Options::new()
        .with_max_pixels(match max {
            0 => MAX_BYTES / PIXEL_BYTES - 1,
            m => m.min(MAX_BYTES / PIXEL_BYTES - 1),
        })
        .with_fallback_to_coded_color(true);
    let img = heifer::decode_srgb_with_options(bytes, &opts).map_err(heif_err)?;
    check_size(img.width as u64, img.height as u64, max)?;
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
