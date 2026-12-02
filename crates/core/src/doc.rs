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

/// One shape. Paths are closed for fills (non-zero winding); open for centre-line strokes.
#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    pub path: BezPath,
    pub fill: Option<Paint>,
    pub stroke: Option<Stroke>,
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
}
