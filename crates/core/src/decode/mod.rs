//! Reading input images. Standard formats go through the `image` crate; the orientation
//! stored in EXIF is applied; animated files give their first frame.

use crate::Error;
use crate::color::srgb_to_linear_f;
use crate::raster::Raster;
use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
use rayon::prelude::*;
use std::io::Cursor;

/// Decodes an image file held in memory. `hint` is the file extension when known.
pub fn decode(bytes: &[u8], hint: Option<&str>) -> Result<Raster, Error> {
    let _ = hint;
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| Error::Decode(e.to_string()))?;
    if reader.format().is_none() {
        return Err(Error::Unsupported("unknown image format".into()));
    }
    let mut limits = Limits::default();
    limits.max_alloc = Some(2 << 30);
    reader.limits(limits);
    let mut dec = reader
        .into_decoder()
        .map_err(|e| Error::Decode(e.to_string()))?;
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
                        srgb_to_linear_f(p[0]),
                        srgb_to_linear_f(p[1]),
                        srgb_to_linear_f(p[2]),
                        p[3],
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
