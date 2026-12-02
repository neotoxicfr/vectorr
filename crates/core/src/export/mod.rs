//! Output formats: SVG, PDF/AI, EPS, DXF, EMF, HPGL, G-code and raster images.

mod cnc;
mod dxf;
mod emf;
mod eps;
mod image_out;
mod pdf;
pub mod svg;

use crate::{Error, Paint, Shape, Stop, VectorDoc};
use kurbo::{BezPath, PathEl, Point};

/// Every file format the engine can write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Svg,
    SvgCompact,
    Pdf,
    Ai,
    Eps,
    Dxf,
    DxfLines,
    Emf,
    Hpgl,
    Gcode,
    Png,
    Jpg,
    Webp,
    Tiff,
    Bmp,
}

/// Laser / CNC settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GcodeOptions {
    /// Cutting feed rate, mm/min.
    pub feed: f64,
    /// Spindle / laser power, the `S` value (0..=1000).
    pub power: u32,
    /// Rapid travel feed rate, mm/min.
    pub travel_feed: f64,
    /// Millimetres per document pixel (before `scale`).
    pub mm_per_px: f64,
}

impl Default for GcodeOptions {
    fn default() -> Self {
        Self {
            feed: 1000.0,
            power: 1000,
            travel_feed: 3000.0,
            mm_per_px: MM_PER_PX,
        }
    }
}

/// Export settings shared by all formats.
#[derive(Clone, Debug)]
pub struct ExportOptions {
    /// Multiplies the size (1.0 = 1 px source = 1 pt / 1 px).
    pub scale: f64,
    /// Background for image formats; `None` = transparent where the format allows it.
    pub background: Option<[u8; 4]>,
    /// JPEG quality, 1..=100.
    pub jpeg_quality: u8,
    pub gcode: GcodeOptions,
    /// Millimetres per document pixel for HPGL (before `scale`).
    pub hpgl_mm_per_px: f64,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            scale: 1.0,
            background: None,
            jpeg_quality: 90,
            gcode: GcodeOptions::default(),
            hpgl_mm_per_px: MM_PER_PX,
        }
    }
}

/// 1 CSS pixel in millimetres (96 dpi).
pub(crate) const MM_PER_PX: f64 = 0.264_583_3;

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Format::Svg | Format::SvgCompact => "svg",
            Format::Pdf => "pdf",
            Format::Ai => "ai",
            Format::Eps => "eps",
            Format::Dxf | Format::DxfLines => "dxf",
            Format::Emf => "emf",
            Format::Hpgl => "plt",
            Format::Gcode => "gcode",
            Format::Png => "png",
            Format::Jpg => "jpg",
            Format::Webp => "webp",
            Format::Tiff => "tiff",
            Format::Bmp => "bmp",
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Format::Svg | Format::SvgCompact => "image/svg+xml",
            Format::Pdf => "application/pdf",
            Format::Ai => "application/illustrator",
            Format::Eps => "application/postscript",
            Format::Dxf | Format::DxfLines => "image/vnd.dxf",
            Format::Emf => "image/emf",
            Format::Hpgl => "application/vnd.hp-HPGL",
            Format::Gcode => "text/x-gcode",
            Format::Png => "image/png",
            Format::Jpg => "image/jpeg",
            Format::Webp => "image/webp",
            Format::Tiff => "image/tiff",
            Format::Bmp => "image/bmp",
        }
    }

    pub fn is_vector(self) -> bool {
        !matches!(
            self,
            Format::Png | Format::Jpg | Format::Webp | Format::Tiff | Format::Bmp
        )
    }
}

/// Writes the document in format `f`.
pub fn export(doc: &VectorDoc, f: Format, o: &ExportOptions) -> Result<Vec<u8>, Error> {
    // Bounded: a huge scale makes vector flattening tolerances (0.1 / scale) loop for ever.
    if !(0.01..=100.0).contains(&o.scale) {
        return Err(Error::Export(format!("invalid scale {}", o.scale)));
    }
    if matches!(f, Format::Hpgl | Format::Gcode) {
        let g = &o.gcode;
        let mm = if f == Format::Hpgl {
            o.hpgl_mm_per_px
        } else {
            g.mm_per_px
        };
        let feed = |v: f64| v.is_finite() && v > 0.0 && v <= 1e6;
        if !(mm > 0.0 && mm <= 100.0) || !feed(g.feed) || !feed(g.travel_feed) || g.power > 100_000
        {
            return Err(Error::Export("invalid cutting options".into()));
        }
    }
    match f {
        Format::Svg | Format::SvgCompact => Ok(svg_scaled(doc, f == Format::SvgCompact, o.scale)),
        Format::Pdf | Format::Ai => Ok(pdf::write(doc, o.scale)),
        Format::Eps => Ok(eps::write(doc, o.scale)),
        Format::Dxf => Ok(dxf::write(doc, o.scale, false)),
        Format::DxfLines => Ok(dxf::write(doc, o.scale, true)),
        Format::Emf => Ok(emf::write(doc, o.scale)),
        Format::Hpgl => Ok(cnc::hpgl(doc, o.scale, o.hpgl_mm_per_px)),
        Format::Gcode => Ok(cnc::gcode(doc, o.scale, &o.gcode)),
        Format::Png | Format::Jpg | Format::Webp | Format::Tiff | Format::Bmp => {
            image_out::write(doc, f, o)
        }
    }
}

/// One file per fill colour (name = `couleur-rrggbb`), same format. Shapes without a fill are
/// grouped by their stroke colour.
pub fn export_split(
    doc: &VectorDoc,
    f: Format,
    o: &ExportOptions,
) -> Result<Vec<(String, Vec<u8>)>, Error> {
    let mut groups: Vec<([u8; 3], Vec<Shape>)> = Vec::new();
    for s in &doc.shapes {
        let Some(c) = shape_color(s) else { continue };
        let key = [c[0], c[1], c[2]];
        match groups.iter_mut().find(|g| g.0 == key) {
            Some(g) => g.1.push(s.clone()),
            None => groups.push((key, vec![s.clone()])),
        }
    }
    groups
        .into_iter()
        .map(|(k, shapes)| {
            let mut d = VectorDoc {
                w: doc.w,
                h: doc.h,
                shapes,
                palette: vec![[k[0], k[1], k[2], 255]],
                stats: doc.stats,
            };
            d.refresh_stats();
            let name = format!("couleur-{:02x}{:02x}{:02x}", k[0], k[1], k[2]);
            export(&d, f, o).map(|bytes| (name, bytes))
        })
        .collect()
}

fn svg_scaled(doc: &VectorDoc, compact: bool, scale: f64) -> Vec<u8> {
    let s = svg::write(doc, compact);
    if (scale - 1.0).abs() < 1e-12 {
        return s.into_bytes();
    }
    let old = format!(r#"width="{}" height="{}""#, doc.w, doc.h);
    let new = format!(
        r#"width="{}" height="{}""#,
        fnum(doc.w as f64 * scale, 3),
        fnum(doc.h as f64 * scale, 3)
    );
    s.replacen(&old, &new, 1).into_bytes()
}

// ---- helpers shared by the writers -------------------------------------------------------

/// Colour that identifies a shape: its fill (gradients: average) or else its stroke.
pub(crate) fn shape_color(s: &Shape) -> Option<[u8; 4]> {
    s.fill
        .as_ref()
        .map(Paint::average)
        .or(s.stroke.map(|k| k.color))
}

/// Decimal text with at most `prec` decimals and no trailing zeros.
pub(crate) fn fnum(v: f64, prec: usize) -> String {
    let mut s = format!("{v:.prec$}");
    if s.contains('.') {
        s.truncate(s.trim_end_matches('0').trim_end_matches('.').len());
    }
    if s == "-0" { "0".into() } else { s }
}

/// A flattened sub-path.
pub(crate) struct Poly {
    pub pts: Vec<Point>,
    pub closed: bool,
}

/// Flattens a path into polylines within `tol` (document units).
pub(crate) fn flatten(path: &BezPath, tol: f64) -> Vec<Poly> {
    let mut out: Vec<Poly> = Vec::new();
    kurbo::flatten(path.elements().iter().copied(), tol, |el| match el {
        PathEl::MoveTo(p) => out.push(Poly {
            pts: vec![p],
            closed: false,
        }),
        PathEl::LineTo(p) => {
            if let Some(l) = out.last_mut() {
                l.pts.push(p);
            }
        }
        PathEl::ClosePath => {
            if let Some(l) = out.last_mut() {
                l.closed = true;
                if l.pts.len() > 2 && l.pts.first() == l.pts.last() {
                    l.pts.pop();
                }
            }
        }
        _ => {}
    });
    out.retain(|p| p.pts.len() >= 2);
    out
}

/// Gradient stops as linear-RGB-free sRGB floats, padded to cover 0..=1 with strictly
/// increasing offsets (what PDF / PostScript stitching functions require).
pub(crate) fn norm_stops(stops: &[Stop]) -> Vec<(f32, [f32; 3])> {
    let rgb = |c: [u8; 4]| {
        [
            c[0] as f32 / 255.0,
            c[1] as f32 / 255.0,
            c[2] as f32 / 255.0,
        ]
    };
    let mut v: Vec<(f32, [f32; 3])> = stops
        .iter()
        .map(|s| (s.offset.clamp(0.0, 1.0), rgb(s.color)))
        .collect();
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    if v.is_empty() {
        v.push((0.0, [0.0; 3]));
    }
    if v[0].0 > 0.0 {
        v.insert(0, (0.0, v[0].1));
    }
    if v.last().is_some_and(|l| l.0 < 1.0) {
        let c = v[v.len() - 1].1;
        v.push((1.0, c));
    }
    if v.len() == 1 {
        let c = v[0].1;
        v.push((1.0, c));
    }
    let n = v.len();
    for i in 1..n {
        let min = v[i - 1].0 + 1e-4;
        if v[i].0 < min {
            v[i].0 = min;
        }
    }
    // Squeeze back under 1 if the nudging pushed past it.
    for i in (0..n - 1).rev() {
        let max = v[i + 1].0 - 1e-4;
        if v[i].0 > max {
            v[i].0 = max;
        }
    }
    v
}
