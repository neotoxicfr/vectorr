//! Vectorr engine: bitmap in, vector art out. No user-interface code lives here.

// Indexed loops over channels, matrix rows and pixel neighbourhoods read better than
// iterator chains in numeric code.
#![allow(clippy::needless_range_loop)]

pub mod centerline;
pub mod classify;
pub mod color;
pub mod complete;
pub mod decode;
pub mod doc;
pub mod export;
pub mod fit;
pub mod gradient;
pub mod metrics;
pub mod palette;
pub mod pipeline;
pub mod pixelart;
pub mod raster;
pub mod refine;
pub mod render;
pub mod segment;
pub mod snap;
pub mod topo;
pub mod tune;

pub use decode::{Limits, decode, decode_with};
pub use doc::{Paint, Prim, Shape, Stats, Stop, Stroke, VectorDoc};
pub use export::{ExportOptions, Format, export, export_split};
pub use metrics::{Fidelity, fidelity};
pub use pipeline::{Background, Colors, Control, Mode, Refine, Session, Settings, Stacking, Stage};
pub use raster::Raster;

/// Everything that can go wrong in the engine.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot read image: {0}")]
    Decode(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("export failed: {0}")]
    Export(String),
    #[error("cancelled")]
    Cancelled,
    /// A bug in the engine (a panic caught by the caller).
    #[error("internal error: {0}")]
    Internal(String),
}
