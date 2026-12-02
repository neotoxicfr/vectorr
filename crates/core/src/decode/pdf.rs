//! PDF: first page rendered on white by `hayro` (pure Rust, CPU only).

use super::check_size;
use crate::Error;
use crate::raster::Raster;
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::{LoadPdfError, Pdf};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};

/// Rendering scale over the page size in points.
const SCALE: f32 = 2.0;
/// Longest side of the rendered page, in pixels.
const MAX_SIDE: f32 = 4096.0;

/// Renders page 1 at twice its size in points, capped to 4096 pixels on the longest side.
pub fn first_page(bytes: &[u8], max: u64) -> Result<Raster, Error> {
    let pdf = Pdf::new(bytes.to_vec()).map_err(|e| match e {
        LoadPdfError::Decryption(_) => Error::Unsupported("encrypted PDF".into()),
        LoadPdfError::Invalid => Error::Decode("invalid PDF".into()),
    })?;
    let page = pdf
        .pages()
        .first()
        .ok_or_else(|| Error::Decode("PDF without pages".into()))?;
    let (pw, ph) = page.render_dimensions();
    if !(pw.is_finite() && ph.is_finite() && pw > 0.0 && ph > 0.0) {
        return Err(Error::Decode("PDF page without size".into()));
    }
    let scale = SCALE.min(MAX_SIDE / pw.max(ph));
    let (w, h) = ((pw * scale).max(1.0), (ph * scale).max(1.0));
    check_size(w as u64, h as u64, max)?;
    let pixmap = render(
        page,
        &RenderCache::new(),
        &InterpreterSettings::default(),
        &RenderSettings::default(),
        &PixmapSettings {
            x_scale: scale,
            y_scale: scale,
            bg_color: WHITE,
        },
    );
    let (w, h) = (pixmap.width() as u32, pixmap.height() as u32);
    check_size(w as u64, h as u64, max)?;
    // Opaque white background: premultiplied and straight alpha are the same.
    Ok(Raster::from_rgba8(w, h, pixmap.data_as_u8_slice()))
}
