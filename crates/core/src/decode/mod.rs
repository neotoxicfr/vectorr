//! Reading input images. Standard formats go through the `image` crate; the orientation
//! stored in EXIF is applied; animated files give their first frame. JPEG XL, PSD, AVIF,
//! HEIC/HEIF and PDF (first page) are handled by pure-Rust decoders in `modern` and `pdf`.
//! Every decoder is guarded: size limits first, corrupt input gives [`Error::Decode`], never a panic.

mod modern;
mod pdf;

use crate::Error;
use crate::color::srgb_to_linear_f;
use crate::raster::Raster;
use image::{DynamicImage, ImageDecoder, ImageReader};
use rayon::prelude::*;
use std::io::Cursor;

/// Largest accepted width or height, in pixels.
pub(crate) const MAX_SIDE: u64 = 32768;
/// Decoded images whose [`Raster`] would need this many bytes or more are refused.
pub(crate) const MAX_BYTES: u64 = 2 << 30;
/// Bytes of one [`Raster`] pixel (`[f32; 4]`).
pub(crate) const PIXEL_BYTES: u64 = 16;

/// What a caller accepts, checked from the file header before any pixel is decoded.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Largest image in pixels; 0 = only the built-in limits.
    pub max_pixels: u64,
    /// PDF input. Its decoder has no cap on decompressed streams, so a hostile file can use
    /// any amount of memory: a public server should leave it off.
    pub pdf: bool,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_pixels: 0,
            pdf: true,
        }
    }
}

/// Refuses empty images, sides above [`MAX_SIDE`], rasters of 2 GiB or more and images above
/// the caller's `max` pixels (0 = no extra limit).
pub(crate) fn check_size(w: u64, h: u64, max: u64) -> Result<(), Error> {
    if w == 0 || h == 0 {
        return Err(Error::Decode("image has no pixels".into()));
    }
    if w > MAX_SIDE || h > MAX_SIDE || w * h * PIXEL_BYTES >= MAX_BYTES {
        return Err(Error::Unsupported(format!("image too large ({w}x{h})")));
    }
    if max > 0 && w * h > max {
        return Err(Error::Unsupported(format!(
            "image too large ({w}x{h}, limit {:.0} megapixels)",
            max as f64 / 1e6
        )));
    }
    Ok(())
}

/// A float sample brought into 0..=1 (NaN gives 0): float files can hold anything.
pub(crate) fn unit(v: f32) -> f32 {
    if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) }
}

/// Runs a third-party decoder, turning a panic on hostile input into [`Error::Decode`].
pub(crate) fn guard<T>(f: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .unwrap_or_else(|_| Err(Error::Decode("corrupt or unsupported file".into())))
}

#[derive(PartialEq)]
enum Kind {
    Jxl,
    Psd,
    Pdf,
    Heif,
    Standard,
}

/// Magic bytes first, then the extension hint (to give a precise error on damaged files).
fn sniff(b: &[u8], hint: Option<&str>) -> Kind {
    const HEIF_BRANDS: [&[u8; 4]; 13] = [
        b"avif", b"avis", b"heic", b"heix", b"hevc", b"hevx", b"heim", b"heis", b"hevm", b"hevs",
        b"mif1", b"msf1", b"miaf",
    ];
    if b.starts_with(&[0xFF, 0x0A]) || b.starts_with(&[0, 0, 0, 0x0C, b'J', b'X', b'L', b' ']) {
        Kind::Jxl
    } else if b.starts_with(b"8BPS") {
        Kind::Psd
    } else if b.len() >= 5 && b[..b.len().min(1024)].windows(5).any(|w| w == b"%PDF-") {
        Kind::Pdf
    } else if b.len() >= 12 && &b[4..8] == b"ftyp" && HEIF_BRANDS.iter().any(|x| &b[8..12] == *x) {
        Kind::Heif
    } else {
        match hint.map(str::to_ascii_lowercase).as_deref() {
            Some("jxl") => Kind::Jxl,
            Some("psd") => Kind::Psd,
            Some("pdf") => Kind::Pdf,
            Some("avif" | "heic" | "heif" | "hif") => Kind::Heif,
            _ => Kind::Standard,
        }
    }
}

/// Decodes an image file held in memory. `hint` is the file extension when known.
pub fn decode(bytes: &[u8], hint: Option<&str>) -> Result<Raster, Error> {
    decode_with(bytes, hint, Limits::default())
}

/// [`decode`] within the caller's [`Limits`], enforced before the pixels are allocated.
pub fn decode_with(bytes: &[u8], hint: Option<&str>, l: Limits) -> Result<Raster, Error> {
    let max = l.max_pixels;
    match sniff(bytes, hint) {
        Kind::Jxl => guard(|| modern::jxl(bytes, max)),
        Kind::Psd => guard(|| modern::psd(bytes, max)),
        Kind::Heif => guard(|| modern::heif(bytes, max)),
        Kind::Pdf if !l.pdf => Err(Error::Unsupported("PDF input is disabled here".into())),
        Kind::Pdf => guard(|| pdf::first_page(bytes, max)),
        Kind::Standard => guard(|| standard(bytes, max)),
    }
}

fn standard(bytes: &[u8], max: u64) -> Result<Raster, Error> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| Error::Decode(e.to_string()))?;
    if reader.format().is_none() {
        return Err(Error::Unsupported("unknown image format".into()));
    }
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(2 << 30);
    reader.limits(limits);
    let mut dec = reader
        .into_decoder()
        .map_err(|e| Error::Decode(e.to_string()))?;
    let (w, h) = dec.dimensions();
    check_size(w as u64, h as u64, max)?;
    let orientation = dec.orientation().ok();
    let mut img = DynamicImage::from_decoder(dec).map_err(|e| Error::Decode(e.to_string()))?;
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    Ok(from_dynamic(img))
}

/// Converts a decoded image (any depth) to a linear [`Raster`].
pub fn from_dynamic(img: DynamicImage) -> Raster {
    let (w, h) = (img.width(), img.height());
    match img {
        DynamicImage::ImageLuma8(_)
        | DynamicImage::ImageLumaA8(_)
        | DynamicImage::ImageRgb8(_)
        | DynamicImage::ImageRgba8(_) => Raster::from_rgba8(w, h, img.to_rgba8().as_raw()),
        _ => {
            let f = img.to_rgba32f();
            let px = f
                .as_raw()
                .par_chunks_exact(4)
                .map(|p| {
                    [
                        srgb_to_linear_f(unit(p[0])),
                        srgb_to_linear_f(unit(p[1])),
                        srgb_to_linear_f(unit(p[2])),
                        unit(p[3]),
                    ]
                })
                .collect();
            Raster { w, h, px }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, ImageFormat, Rgba};

    fn encode(img: DynamicImage, f: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, f).unwrap();
        out.into_inner()
    }

    #[test]
    fn png_16_bit_keeps_precision() {
        let img = ImageBuffer::from_fn(4, 1, |x, _| Rgba([x as u16 * 1000 + 1, 0, 65535, 65535]));
        let r = decode(
            &encode(DynamicImage::ImageRgba16(img), ImageFormat::Png),
            None,
        )
        .unwrap();
        assert_eq!((r.w, r.h), (4, 1));
        assert!(r.px[1][0] > r.px[0][0] && r.px[1][0] < r.px[2][0]);
        assert!((r.px[0][2] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn png_and_jpeg_decode() {
        let img =
            DynamicImage::ImageRgba8(ImageBuffer::from_pixel(5, 3, Rgba([200, 100, 50, 255])));
        let p = decode(&encode(img.clone(), ImageFormat::Png), Some("png")).unwrap();
        assert_eq!(&p.to_rgba8()[0..4], &[200, 100, 50, 255]);
        let j = decode(
            &encode(DynamicImage::ImageRgb8(img.to_rgb8()), ImageFormat::Jpeg),
            None,
        )
        .unwrap();
        assert_eq!((j.w, j.h), (5, 3));
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(decode(b"not an image at all", None).is_err());
        assert!(decode(&[], None).is_err());
    }
}
