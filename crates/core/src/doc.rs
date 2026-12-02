//! The vector result: an ordered list of filled (or stroked) shapes.

use kurbo::{BezPath, PathEl, Point};

/// A colour stop of a gradient; `offset` in 0..=1, colour in 8-bit sRGB + alpha.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stop {
    pub offset: f32,
    pub color: [u8; 4],
}

/// How a shape is painted.
#[derive(Clone, Debug, PartialEq)]
pub enum Paint {
    Solid([u8; 4]),
    Linear {
        p0: Point,
        p1: Point,
        stops: Vec<Stop>,
    },
    Radial {
        c: Point,
        r: f64,
        stops: Vec<Stop>,
    },
}

impl Paint {
    /// A representative flat colour (gradients: the colour at the middle).
    pub fn average(&self) -> [u8; 4] {
        match self {
            Paint::Solid(c) => *c,
            Paint::Linear { stops, .. } | Paint::Radial { stops, .. } => {
                stops.get(stops.len() / 2).map_or([0, 0, 0, 0], |s| s.color)
            }
        }
    }
}

/// A stroke: width in document units and colour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stroke {
    pub width: f32,
    pub color: [u8; 4],
}

/// A simple figure a shape exactly is, so writers can emit it natively (`<circle>`, DXF
/// `CIRCLE`, G-code `G2`). Angles in radians, clockwise on screen (y down).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Prim {
    Circle {
        c: Point,
        r: f64,
    },
    Ellipse {
        c: Point,
        rx: f64,
        ry: f64,
        rot: f64,
    },
    /// Rectangle of size `w`×`h` centred on `c`, turned by `rot`, corner radius `r` (0: sharp).
    Rect {
        c: Point,
        w: f64,
        h: f64,
        rot: f64,
        r: f64,
    },
}

impl Prim {
    /// Signed distance from `q` to the outline (negative inside). Exact for circles and
    /// rectangles, measured along the ray from the centre for ellipses.
    pub fn sdf(&self, q: Point) -> f64 {
        match *self {
            Prim::Circle { c, r } => q.distance(c) - r,
            Prim::Ellipse { c, rx, ry, rot } => {
                let d = q - c;
                let (cs, sn) = (rot.cos(), rot.sin());
                let (u, v) = (d.x * cs + d.y * sn, -d.x * sn + d.y * cs);
                let k = ((u / rx).powi(2) + (v / ry).powi(2)).sqrt();
                if k < 1e-9 {
                    -rx.min(ry)
                } else {
                    u.hypot(v) * (1.0 - 1.0 / k)
                }
            }
            Prim::Rect { c, w, h, rot, r } => {
                let d = q - c;
                let (cs, sn) = (rot.cos(), rot.sin());
                let (u, v) = (d.x * cs + d.y * sn, -d.x * sn + d.y * cs);
                let (qx, qy) = (u.abs() - w / 2.0 + r, v.abs() - h / 2.0 + r);
                qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
            }
        }
    }

    /// Length of the outline (Ramanujan's approximation for ellipses).
    pub fn perimeter(&self) -> f64 {
        use std::f64::consts::PI;
        match *self {
            Prim::Circle { r, .. } => 2.0 * PI * r,
            Prim::Ellipse { rx, ry, .. } => {
                PI * (3.0 * (rx + ry) - ((3.0 * rx + ry) * (rx + 3.0 * ry)).sqrt())
            }
            Prim::Rect { w, h, r, .. } => 2.0 * (w + h) - (8.0 - 2.0 * PI) * r,
        }
    }

    /// Scales by `(sx, sy)` about the origin; `None` when the scale is not uniform enough
    /// for the figure to stay of the same kind.
    pub fn scaled(self, sx: f64, sy: f64) -> Option<Prim> {
        if (sx - sy).abs() > 1e-3 * sx.abs().max(sy.abs()) {
            return None;
        }
        let k = 0.5 * (sx + sy);
        let p = |c: Point| Point::new(c.x * sx, c.y * sy);
        Some(match self {
            Prim::Circle { c, r } => Prim::Circle { c: p(c), r: r * k },
            Prim::Ellipse { c, rx, ry, rot } => Prim::Ellipse {
                c: p(c),
                rx: rx * k,
                ry: ry * k,
                rot,
            },
            Prim::Rect { c, w, h, rot, r } => Prim::Rect {
                c: p(c),
                w: w * k,
                h: h * k,
                rot,
                r: r * k,
            },
        })
    }
}

/// One shape. Paths are closed for fills (non-zero winding); open for centre-line strokes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shape {
    pub path: BezPath,
    pub fill: Option<Paint>,
    pub stroke: Option<Stroke>,
    /// Set when the path is exactly this figure (the path stays the reference geometry).
    pub prim: Option<Prim>,
    /// With `prim`: the shape is `prim` minus this figure (a notch, a crescent).
    pub cut: Option<Prim>,
}

impl Shape {
    /// The colour the shape is listed under: its fill (a gradient's middle colour) or its stroke.
    pub fn key_color(&self) -> Option<[u8; 4]> {
        match (&self.fill, &self.stroke) {
            (Some(p), _) => Some(p.average()),
            (None, Some(st)) => Some(st.color),
            (None, None) => None,
        }
    }
}

/// Shapes of one colour, for the layer list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layer {
    pub color: [u8; 4],
    pub shapes: usize,
    /// Painted area as a share of the image (0–1); strokes count length × width.
    pub coverage: f64,
    /// On top at three or four corners of the image.
    pub background: bool,
}

/// Figures shown to the user and used by the bench.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stats {
    pub shapes: usize,
    pub nodes: usize,
    pub colors: usize,
    pub millis: u64,
}

/// Document in pixel units of the source image (1 px = 1 unit), origin top-left.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VectorDoc {
    pub w: u32,
    pub h: u32,
    pub shapes: Vec<Shape>,
    /// Distinct flat colours, most used first.
    pub palette: Vec<[u8; 4]>,
    pub stats: Stats,
}

impl VectorDoc {
    /// Number of path nodes (end points of segments), the usual "complexity" figure.
    pub fn node_count(&self) -> usize {
        self.shapes
            .iter()
            .map(|s| {
                s.path
                    .elements()
                    .iter()
                    .filter(|e| !matches!(e, PathEl::ClosePath))
                    .count()
            })
            .sum()
    }

    /// Fills `stats.shapes`, `stats.nodes` and `stats.colors` from the content.
    pub fn refresh_stats(&mut self) {
        self.stats.shapes = self.shapes.len();
        self.stats.nodes = self.node_count();
        self.stats.colors = self.palette.len();
    }

    /// Shapes grouped by colour, largest coverage first.
    pub fn layers(&self) -> Vec<Layer> {
        use kurbo::Shape as _;
        let mut out: Vec<Layer> = Vec::new();
        for s in &self.shapes {
            let Some(c) = s.key_color() else { continue };
            let area = if s.fill.is_some() {
                s.path.area().abs()
            } else {
                s.path.perimeter(0.5) * s.stroke.map_or(0.0, |st| st.width as f64)
            };
            match out.iter_mut().find(|l| l.color[..3] == c[..3]) {
                Some(l) => {
                    l.shapes += 1;
                    l.coverage += area;
                }
                None => out.push(Layer {
                    color: c,
                    shapes: 1,
                    coverage: area,
                    background: false,
                }),
            }
        }
        let (w, h) = (self.w as f64, self.h as f64);
        for l in &mut out {
            l.coverage = (l.coverage / (w * h).max(1.0)).min(1.0);
        }
        let corners = [
            (0.5, 0.5),
            (w - 0.5, 0.5),
            (0.5, h - 0.5),
            (w - 0.5, h - 0.5),
        ];
        let mut votes = vec![0; out.len()];
        for (x, y) in corners {
            let top = self
                .shapes
                .iter()
                .rev()
                .find(|s| s.fill.is_some() && s.path.contains(Point::new(x, y)))
                .and_then(Shape::key_color);
            if let Some(i) = top.and_then(|c| out.iter().position(|l| l.color[..3] == c[..3])) {
                votes[i] += 1;
            }
        }
        if let Some(i) = votes.iter().position(|&v| v >= 3) {
            out[i].background = true;
        }
        out.sort_by(|a, b| b.coverage.total_cmp(&a.coverage));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::{Rect, Shape as _};

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64, c: [u8; 4]) -> Shape {
        Shape {
            path: Rect::new(x0, y0, x1, y1).to_path(0.1),
            fill: Some(Paint::Solid(c)),
            stroke: None,
            prim: None,
            cut: None,
        }
    }

    #[test]
    fn layers_share_and_background() {
        let doc = VectorDoc {
            w: 10,
            h: 10,
            shapes: vec![
                rect(0.0, 0.0, 10.0, 10.0, [255, 255, 255, 255]),
                rect(2.0, 2.0, 4.0, 4.0, [255, 0, 0, 255]),
                rect(5.0, 5.0, 7.0, 7.0, [255, 0, 0, 255]),
            ],
            ..Default::default()
        };
        let l = doc.layers();
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].color, [255, 255, 255, 255]);
        assert!(l[0].background && !l[1].background);
        assert!((l[0].coverage - 1.0).abs() < 1e-9);
        assert_eq!(l[1].shapes, 2);
        assert!((l[1].coverage - 0.08).abs() < 1e-9);
    }

    #[test]
    fn no_background_without_corners() {
        let doc = VectorDoc {
            w: 10,
            h: 10,
            shapes: vec![rect(1.0, 1.0, 9.0, 9.0, [0, 0, 0, 255])],
            ..Default::default()
        };
        assert!(!doc.layers()[0].background);
    }
}
