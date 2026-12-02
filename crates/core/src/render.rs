//! Draws a [`VectorDoc`] with tiny-skia (preview, bitmap export, fidelity measurement).

use crate::doc::{Paint, Shape, Stop, VectorDoc};
use crate::raster::Raster;
use kurbo::PathEl;
use tiny_skia as sk;

fn sk_color(c: [u8; 4]) -> sk::Color {
    sk::Color::from_rgba8(c[0], c[1], c[2], c[3])
}

fn sk_stops(stops: &[Stop]) -> Vec<sk::GradientStop> {
    stops
        .iter()
        .map(|s| sk::GradientStop::new(s.offset, sk_color(s.color)))
        .collect()
}

/// Converts a kurbo path to a tiny-skia path (`None` when empty).
pub fn to_sk_path(p: &kurbo::BezPath) -> Option<sk::Path> {
    let mut b = sk::PathBuilder::new();
    for el in p.elements() {
        match *el {
            PathEl::MoveTo(a) => b.move_to(a.x as f32, a.y as f32),
            PathEl::LineTo(a) => b.line_to(a.x as f32, a.y as f32),
            PathEl::QuadTo(a, c) => b.quad_to(a.x as f32, a.y as f32, c.x as f32, c.y as f32),
            PathEl::CurveTo(a, c, d) => b.cubic_to(
                a.x as f32, a.y as f32, c.x as f32, c.y as f32, d.x as f32, d.y as f32,
            ),
            PathEl::ClosePath => b.close(),
        }
    }
    b.finish()
}

fn shader(p: &Paint) -> Option<sk::Shader<'static>> {
    Some(match p {
        Paint::Solid(c) => sk::Shader::SolidColor(sk_color(*c)),
        Paint::Linear { p0, p1, stops } => sk::LinearGradient::new(
            sk::Point::from_xy(p0.x as f32, p0.y as f32),
            sk::Point::from_xy(p1.x as f32, p1.y as f32),
            sk_stops(stops),
            sk::SpreadMode::Pad,
            sk::Transform::identity(),
        )?,
        Paint::Radial { c, r, stops } => sk::RadialGradient::new(
            sk::Point::from_xy(c.x as f32, c.y as f32),
            0.0,
            sk::Point::from_xy(c.x as f32, c.y as f32),
            *r as f32,
            sk_stops(stops),
            sk::SpreadMode::Pad,
            sk::Transform::identity(),
        )?,
    })
}

fn draw_shape(pm: &mut sk::Pixmap, s: &Shape, t: sk::Transform) {
    let Some(path) = to_sk_path(&s.path) else {
        return;
    };
    if let Some(fill) = &s.fill
        && let Some(sh) = shader(fill)
    {
        let paint = sk::Paint {
            shader: sh,
            anti_alias: true,
            ..Default::default()
        };
        pm.fill_path(&path, &paint, sk::FillRule::Winding, t, None);
    }
    if let Some(st) = &s.stroke {
        let mut paint = sk::Paint::default();
        paint.set_color(sk_color(st.color));
        paint.anti_alias = true;
        let stroke = sk::Stroke {
            width: st.width,
            line_cap: sk::LineCap::Round,
            line_join: sk::LineJoin::Round,
            ..Default::default()
        };
        pm.stroke_path(&path, &paint, &stroke, t, None);
    }
}

/// Renders the document at `scale` (1.0 = source pixel size) over an optional background.
pub fn render(doc: &VectorDoc, scale: f32, background: Option<[u8; 4]>) -> sk::Pixmap {
    let w = ((doc.w as f32 * scale).round() as u32).max(1);
    let h = ((doc.h as f32 * scale).round() as u32).max(1);
    let mut pm = sk::Pixmap::new(w, h).expect("non-zero pixmap");
    if let Some(bg) = background {
        pm.fill(sk_color(bg));
    }
    let t = sk::Transform::from_scale(scale, scale);
    for s in &doc.shapes {
        draw_shape(&mut pm, s, t);
    }
    pm
}

/// Renders at source size into a [`Raster`] (straight alpha).
pub fn render_raster(doc: &VectorDoc, background: Option<[u8; 4]>) -> Raster {
    let pm = render(doc, 1.0, background);
    let mut bytes = Vec::with_capacity(pm.data().len());
    for p in pm.pixels() {
        let c = p.demultiply();
        bytes.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    Raster::from_rgba8(pm.width(), pm.height(), &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::Shape;
    use kurbo::{Rect, Shape as _};

    #[test]
    fn square_renders_exact_colour() {
        let doc = VectorDoc {
            w: 8,
            h: 8,
            shapes: vec![Shape {
                path: Rect::new(2.0, 2.0, 6.0, 6.0).to_path(0.1),
                fill: Some(Paint::Solid([10, 200, 30, 255])),
                stroke: None,
                prim: None,
                cut: None,
            }],
            ..Default::default()
        };
        let r = render_raster(&doc, Some([255, 255, 255, 255])).to_rgba8();
        let at = |x: usize, y: usize| &r[(y * 8 + x) * 4..(y * 8 + x) * 4 + 4];
        assert_eq!(at(3, 3), &[10, 200, 30, 255]);
        assert_eq!(at(0, 0), &[255, 255, 255, 255]);
    }
}
