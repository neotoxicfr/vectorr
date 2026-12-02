//! Input formats beyond the basics: JPEG XL, PSD, PDF, AVIF, HEIC, plus CMYK JPEG, animated
//! GIF and EXIF orientation through `image`. Test files are generated here, except
//! `tests/data/*` (made by the `ravif` and `jpeg-encoder` crates from synthetic pixels: public
//! domain, no third-party picture).

use image::codecs::gif::GifEncoder;
use image::{Delay, DynamicImage, Frame, ImageBuffer, ImageFormat, Rgba, RgbaImage};
use std::io::Cursor;
use vectorr_core::{Error, Limits, decode, decode_with};
use zune_core::bit_depth::BitDepth;
use zune_core::colorspace::ColorSpace;
use zune_core::options::EncoderOptions;

/// sRGB bytes of pixel `(x, y)`.
fn px(r: &vectorr_core::Raster, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * r.w + x) * 4) as usize;
    r.to_rgba8()[i..i + 4].try_into().unwrap()
}

fn near(a: [u8; 4], b: [u8; 4], tol: i32) -> bool {
    a.iter()
        .zip(b)
        .all(|(&x, y)| (x as i32 - y as i32).abs() <= tol)
}

/// Left half red, right half blue, opaque.
fn two_colours(w: u32, h: u32) -> Vec<u8> {
    let mut v = Vec::new();
    for _ in 0..h {
        for x in 0..w {
            v.extend_from_slice(if x < w / 2 {
                &[200, 30, 30, 255]
            } else {
                &[30, 30, 200, 255]
            });
        }
    }
    v
}

/// Every prefix length worth trying must give an error or an image, never a panic.
fn truncations_never_panic(file: &[u8], hint: Option<&str>) {
    for cut in [
        0,
        1,
        4,
        11,
        12,
        30,
        file.len() / 4,
        file.len() / 2,
        file.len() - 1,
    ] {
        let _ = decode(&file[..cut.min(file.len())], hint);
    }
    assert!(decode(&file[..file.len().min(10)], hint).is_err());
}

#[test]
fn jpeg_xl_lossless() {
    let rgb: Vec<u8> = two_colours(16, 8)
        .chunks(4)
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    let opts = EncoderOptions::new(16, 8, ColorSpace::RGB, BitDepth::Eight);
    let mut out = Vec::new();
    zune_jpegxl::JxlSimpleEncoder::new(&rgb, opts)
        .encode(&mut out)
        .unwrap();
    let r = decode(&out, Some("jxl")).unwrap();
    assert_eq!((r.w, r.h), (16, 8));
    assert!(
        near(px(&r, 2, 3), [200, 30, 30, 255], 1),
        "{:?}",
        px(&r, 2, 3)
    );
    assert!(near(px(&r, 12, 3), [30, 30, 200, 255], 1));
    // Without the extension hint too (magic bytes).
    assert_eq!(decode(&out, None).unwrap().w, 16);
    truncations_never_panic(&out, Some("jxl"));
}

/// A raw (uncompressed) 8-bit PSD, planar channels: R, G, B[, A].
fn psd_file(w: u32, h: u32, mode: u16, depth: u16, planes: &[Vec<u8>]) -> Vec<u8> {
    let mut f = b"8BPS".to_vec();
    f.extend_from_slice(&1u16.to_be_bytes());
    f.extend_from_slice(&[0; 6]);
    f.extend_from_slice(&(planes.len() as u16).to_be_bytes());
    f.extend_from_slice(&h.to_be_bytes());
    f.extend_from_slice(&w.to_be_bytes());
    f.extend_from_slice(&depth.to_be_bytes());
    f.extend_from_slice(&mode.to_be_bytes());
    f.extend_from_slice(&[0; 12]); // colour mode data, image resources, layer and mask: empty
    f.extend_from_slice(&0u16.to_be_bytes()); // raw
    for p in planes {
        f.extend_from_slice(p);
    }
    f
}

#[test]
fn psd_composite() {
    let n = 4 * 2;
    let planes = [vec![200u8; n], vec![30; n], vec![10; n], vec![128; n]];
    let r = decode(&psd_file(4, 2, 3, 8, &planes), Some("psd")).unwrap();
    assert_eq!((r.w, r.h), (4, 2));
    assert!(
        near(px(&r, 1, 1), [200, 30, 10, 128], 1),
        "{:?}",
        px(&r, 1, 1)
    );
    let gray = decode(&psd_file(4, 2, 1, 8, &[vec![90u8; n]]), None).unwrap();
    assert!(near(px(&gray, 0, 0), [90, 90, 90, 255], 1));
    truncations_never_panic(&psd_file(4, 2, 3, 8, &planes), None);
}

#[test]
fn psd_packbits_and_hostile_lengths() {
    // 3×1 RGB, each row packed as "repeat value 3 times" (0xFE = -2 → 3 bytes).
    let mut f = psd_file(3, 1, 3, 8, &[]);
    f.truncate(f.len() - 2);
    f[12..14].copy_from_slice(&3u16.to_be_bytes()); // 3 channels
    f.extend_from_slice(&1u16.to_be_bytes());
    f.extend_from_slice(&[0, 2, 0, 2, 0, 2]);
    f.extend_from_slice(&[0xFE, 200, 0xFE, 30, 0xFE, 10]);
    let r = decode(&f, None).unwrap();
    assert!(
        near(px(&r, 2, 0), [200, 30, 10, 255], 1),
        "{:?}",
        px(&r, 2, 0)
    );
    truncations_never_panic(&f, None);
    // A resource section claiming 4 GiB, and a row overrunning its width: refused, no allocation.
    let mut bad = psd_file(3, 1, 3, 8, &[vec![0; 3], vec![0; 3], vec![0; 3]]);
    bad[30..34].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(decode(&bad, None).is_err());
    let mut over = f.clone();
    let k = over.len() - 6;
    over[k] = 0xF0; // repeat 17 times into a 3-pixel row
    assert!(decode(&over, None).is_err());
}

#[test]
fn psd_unsupported_modes_are_refused_not_garbled() {
    let n = 4 * 2;
    let cmyk = psd_file(4, 2, 4, 8, &vec![vec![0u8; n]; 4]);
    assert!(matches!(decode(&cmyk, None), Err(Error::Unsupported(_))));
    let deep = psd_file(4, 2, 3, 16, &vec![vec![0u8; 2 * n]; 3]);
    assert!(matches!(decode(&deep, None), Err(Error::Unsupported(_))));
    let huge = psd_file(40000, 40000, 3, 8, &[]);
    assert!(decode(&huge, None).is_err());
}

fn pdf_file(w: f32, h: f32) -> Vec<u8> {
    use pdf_writer::{Content, Finish, Name, Pdf, Rect, Ref, Str};
    let (cat, tree, page, content, font) = (
        Ref::new(1),
        Ref::new(2),
        Ref::new(3),
        Ref::new(4),
        Ref::new(5),
    );
    let mut pdf = Pdf::new();
    pdf.catalog(cat).pages(tree);
    pdf.pages(tree).kids([page]).count(1);
    let mut p = pdf.page(page);
    p.media_box(Rect::new(0.0, 0.0, w, h))
        .parent(tree)
        .contents(content);
    p.resources().fonts().pair(Name(b"F1"), font);
    p.finish();
    pdf.type1_font(font).base_font(Name(b"Helvetica"));
    let mut c = Content::new();
    // Red square in the left half, black text in the right half.
    c.set_fill_rgb(0.8, 0.1, 0.1)
        .rect(0.0, 0.0, w / 2.0, h)
        .fill_nonzero();
    c.set_fill_gray(0.0)
        .begin_text()
        .set_font(Name(b"F1"), h * 0.8)
        .next_line(w / 2.0 + 2.0, h * 0.1)
        .show(Str(b"HH"))
        .end_text();
    pdf.stream(content, &c.finish());
    pdf.finish()
}

#[test]
fn pdf_first_page_renders_shapes_and_standard_fonts() {
    let r = decode(&pdf_file(100.0, 50.0), Some("pdf")).unwrap();
    assert_eq!((r.w, r.h), (200, 100), "2x the size in points");
    assert!(
        near(px(&r, 20, 50), [204, 25, 25, 255], 2),
        "{:?}",
        px(&r, 20, 50)
    );
    let right = r.to_rgba8();
    let dark = right
        .chunks(4)
        .enumerate()
        .filter(|(i, p)| (*i as u32 % r.w) >= r.w / 2 && p[0] < 100)
        .count();
    assert!(
        dark > 100,
        "text without embedded font drawn: {dark} dark pixels"
    );
    truncations_never_panic(&pdf_file(100.0, 50.0), Some("pdf"));
}

#[test]
fn pdf_resolution_is_capped_at_4096() {
    let r = decode(&pdf_file(3000.0, 1500.0), None).unwrap();
    assert_eq!((r.w, r.h), (4096, 2048));
}

#[test]
fn avif_file() {
    let file = include_bytes!("data/two-colours.avif");
    let r = decode(file, Some("avif")).unwrap();
    assert_eq!((r.w, r.h), (16, 16));
    assert!(
        near(px(&r, 2, 8), [200, 30, 30, 255], 12),
        "{:?}",
        px(&r, 2, 8)
    );
    assert!(
        near(px(&r, 13, 8), [30, 30, 200, 255], 12),
        "{:?}",
        px(&r, 13, 8)
    );
    assert_eq!(decode(file, None).unwrap().w, 16);
    truncations_never_panic(file, Some("avif"));
}

#[test]
fn heic_encoded_here() {
    let rgba = two_colours(32, 16);
    let opts = heifer::EncodeOptions::new().with_quality(95);
    let file =
        heifer::encode_rgba8_with_format(32, 16, &rgba, heifer::EncodeFormat::Lossless, &opts)
            .unwrap();
    let r = decode(&file, Some("heic")).unwrap();
    assert_eq!((r.w, r.h), (32, 16));
    assert!(
        near(px(&r, 3, 3), [200, 30, 30, 255], 2),
        "{:?}",
        px(&r, 3, 3)
    );
    assert!(near(px(&r, 28, 3), [30, 30, 200, 255], 2));
    truncations_never_panic(&file, Some("heic"));
}

#[test]
fn garbage_and_oversize_are_errors() {
    assert!(matches!(
        decode(b"%PDF-1.4 nope", None),
        Err(Error::Decode(_))
    ));
    assert!(decode(b"8BPS", None).is_err());
    assert!(decode(&[0xFF, 0x0A, 1, 2, 3], None).is_err());
    let mut ftyp = vec![0, 0, 0, 16];
    ftyp.extend_from_slice(b"ftypheic\0\0\0\0");
    assert!(decode(&ftyp, None).is_err());
    // A PNG whose header declares 40000 x 40000.
    let mut png = Vec::new();
    ImageBuffer::from_pixel(2, 2, Rgba([0u8, 0, 0, 255]))
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .unwrap();
    png[16..20].copy_from_slice(&40000u32.to_be_bytes());
    png[20..24].copy_from_slice(&40000u32.to_be_bytes());
    assert!(decode(&png, None).is_err());
}

#[test]
fn cmyk_jpeg_converts_to_rgb() {
    let r = decode(include_bytes!("data/cmyk.jpg"), Some("jpg")).unwrap();
    assert_eq!((r.w, r.h), (8, 8));
    let p = px(&r, 4, 4);
    // C=0.8 M=0.1 Y=0.1 K=0 is a light cyan-blue: red clearly lower than green and blue.
    assert!(p[0] + 40 < p[1] && p[0] + 40 < p[2], "{p:?}");
}

#[test]
fn animated_gif_gives_first_frame() {
    let mut out = Vec::new();
    {
        let mut enc = GifEncoder::new(&mut out);
        for c in [[255u8, 0, 0, 255], [0, 0, 255, 255]] {
            let img = RgbaImage::from_pixel(6, 4, Rgba(c));
            enc.encode_frame(Frame::from_parts(
                img,
                0,
                0,
                Delay::from_numer_denom_ms(100, 1),
            ))
            .unwrap();
        }
    }
    let r = decode(&out, Some("gif")).unwrap();
    assert_eq!((r.w, r.h), (6, 4));
    assert!(near(px(&r, 1, 1), [255, 0, 0, 255], 2));
}

#[test]
fn exif_orientation_is_applied() {
    // 4 x 2 image, left half red, right half blue.
    let img = DynamicImage::ImageRgb8(image::RgbImage::from_fn(4, 2, |x, _| {
        if x < 2 {
            image::Rgb([255, 0, 0])
        } else {
            image::Rgb([0, 0, 255])
        }
    }));
    let mut jpg = Vec::new();
    img.write_to(&mut Cursor::new(&mut jpg), ImageFormat::Jpeg)
        .unwrap();
    // Insert an APP1/Exif segment right after SOI: orientation 6 (rotate 90 clockwise).
    let mut app1 = b"Exif\0\0MM\0*\0\0\0\x08".to_vec();
    app1.extend_from_slice(&[0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0, 0, 0]);
    let mut tagged = vec![0xFF, 0xD8, 0xFF, 0xE1];
    tagged.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
    tagged.extend_from_slice(&app1);
    tagged.extend_from_slice(&jpg[2..]);
    let r = decode(&tagged, None).unwrap();
    assert_eq!((r.w, r.h), (2, 4), "rotated: sides swapped");
    // Rotating 90 clockwise puts the left (red) half on top.
    assert!(
        px(&r, 0, 0)[0] > 200 && px(&r, 0, 3)[2] > 200,
        "{:?} {:?}",
        px(&r, 0, 0),
        px(&r, 0, 3)
    );
}

/// The caller's limits apply from the header, whatever the format.
#[test]
fn caller_limits() {
    let small = Limits {
        max_pixels: 100,
        pdf: true,
    };
    let n = 20 * 10;
    let psd = psd_file(20, 10, 3, 8, &[vec![0; n], vec![0; n], vec![0; n]]);
    assert!(matches!(
        decode_with(&psd, None, small),
        Err(Error::Unsupported(_))
    ));
    let mut png = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(RgbaImage::new(20, 10))
        .write_to(&mut png, ImageFormat::Png)
        .unwrap();
    assert!(decode_with(png.get_ref(), None, small).is_err());
    assert!(decode_with(png.get_ref(), None, Limits::default()).is_ok());
    let no_pdf = Limits {
        max_pixels: 0,
        pdf: false,
    };
    let pdf = pdf_file(100.0, 50.0);
    assert!(matches!(
        decode_with(&pdf, None, no_pdf),
        Err(Error::Unsupported(_))
    ));
}
