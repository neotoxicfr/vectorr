//! User settings and the vectorisation pipeline, with per-stage caching so that moving a
//! slider only recomputes the stages it affects.

use crate::doc::{Paint, Shape, Stroke, VectorDoc};
use crate::fit::{FitOpts, fit_all, loop_path, loop_path_with, offset_segs, prim_segs, push_seg};
use crate::gradient::{self, GradOpts};
use crate::palette::{Feat, PaletteOpts, Purity, estimate, purity};
use crate::raster::Raster;
use crate::segment::{Seg, SegOpts, segment, split_by_edges};
use crate::topo::{OUT, Topo, build};
use crate::tune::tune;
use crate::{Error, color};
use kurbo::{Affine, BezPath, ParamCurve, Point, Vec2};
use rayon::prelude::*;
use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Auto,
    Illustration,
    Photo,
    PixelArt,
    LineArt,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Colors {
    Auto,
    Max(u16),
    Fixed(Vec<[u8; 3]>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refine {
    Off,
    Fast,
    Best,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Background {
    Keep,
    Remove,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stacking {
    /// Shapes drawn largest first, without holes where a later shape covers them (no seams).
    Stacked,
    /// Exact abutting pieces with holes.
    Cutouts,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub mode: Mode,
    /// 0 = simplest, 1 = most detailed.
    pub detail: f32,
    pub colors: Colors,
    /// 0 = tight to the pixels, 1 = smoothest.
    pub smoothness: f32,
    /// 0 = rounded, 1 = many sharp corners.
    pub corners: f32,
    /// Straightens nearly horizontal, vertical, parallel or perpendicular lines and evens
    /// out nearly concentric or equal circles (see [`crate::snap`]).
    pub geometric: bool,
    /// Pixel art: every pixel stays a square (exact grid polygons) instead of smooth curves.
    pub sharp_pixels: bool,
    pub gradients: bool,
    pub refine: Refine,
    pub background: Background,
    pub stacking: Stacking,
    /// Work on a copy no larger than this (preview); the result keeps source coordinates.
    pub max_side: Option<u32>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mode: Mode::Auto,
            detail: 0.5,
            colors: Colors::Auto,
            smoothness: 0.5,
            corners: 0.5,
            geometric: false,
            sharp_pixels: false,
            gradients: true,
            refine: Refine::Fast,
            background: Background::Keep,
            stacking: Stacking::Stacked,
            max_side: None,
        }
    }
}

/// Pipeline stages reported to the progress callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Prepare,
    Palette,
    Segment,
    Trace,
    Fit,
    Done,
}

/// Cancellation flag and progress callback.
pub struct Control {
    pub cancel: Arc<AtomicBool>,
    pub progress: Box<dyn Fn(Stage) + Send + Sync>,
}

impl Default for Control {
    fn default() -> Self {
        Self {
            cancel: Arc::new(AtomicBool::new(false)),
            progress: Box::new(|_| {}),
        }
    }
}

impl Control {
    fn step(&self, s: Stage) -> Result<(), Error> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        (self.progress)(s);
        Ok(())
    }
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

/// Geometric interpolation (for scale-like parameters).
#[inline]
fn logl(a: f64, b: f64, t: f32) -> f64 {
    a * (b / a).powf(t.clamp(0.0, 1.0) as f64)
}

struct Prepared {
    max_side: Option<u32>,
    src: Raster,
    feat: Vec<Feat>,
    purity: Purity,
}

struct Segmented {
    key: (u32, Colors, bool, bool),
    pal: Vec<Feat>,
    seg: Seg,
    /// Final regions (after gradient merging) and, per region, its palette label and paint.
    region: Vec<u32>,
    reg_label: Vec<u16>,
    paint: Vec<Option<Paint>>,
    topo: Topo,
}

struct Fitted {
    key: (u32, u32, bool, Refine),
    curves: crate::fit::Fitted,
}

/// One image being vectorised, with cached intermediate results.
pub struct Session {
    original: Raster,
    prepared: Option<Prepared>,
    segmented: Option<Segmented>,
    fitted: Option<Fitted>,
    /// Engine chosen by the automatic mode (computed once per image).
    auto: Option<Mode>,
}

fn features(r: &Raster) -> Vec<Feat> {
    r.oklab()
        .par_iter()
        .map(|p| [p[0] * p[3], p[1] * p[3], p[2] * p[3], p[3]])
        .collect()
}

/// Palette feature to 8-bit sRGB + alpha.
pub fn feat_to_rgba(f: &Feat) -> [u8; 4] {
    if f[3] < 1e-4 {
        return [0, 0, 0, 0];
    }
    let lab = [f[0] / f[3], f[1] / f[3], f[2] / f[3]];
    let c = color::oklab_to_srgb8(lab);
    [c[0], c[1], c[2], (f[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u8]
}

impl Session {
    pub fn new(src: Raster) -> Self {
        Self {
            original: src,
            prepared: None,
            segmented: None,
            fitted: None,
            auto: None,
        }
    }

    pub fn source(&self) -> &Raster {
        &self.original
    }

    /// The engine the automatic mode uses for this image ([`crate::classify`]).
    pub fn auto_mode(&mut self) -> Mode {
        *self
            .auto
            .get_or_insert_with(|| crate::classify::classify(&self.original))
    }

    pub fn run(&mut self, s: &Settings, c: &Control) -> Result<VectorDoc, Error> {
        let t0 = Instant::now();
        if self.original.is_empty() {
            return Ok(VectorDoc {
                w: self.original.w,
                h: self.original.h,
                ..Default::default()
            });
        }
        c.step(Stage::Prepare)?;
        let mode = match s.mode {
            // Line art stays with the illustration engine in automatic mode: it already
            // draws constant-width lines as strokes, and follows the drawing more closely
            // than centre lines (bench 02/12/2026: text 0.996 vs 0.964 SSIM, sketch 0.998 vs
            // 0.992), at more nodes. The line-art engine is there when chosen.
            Mode::Auto => match self.auto_mode() {
                Mode::LineArt => Mode::Illustration,
                m => m,
            },
            m => m,
        };
        // Pixel art and line art have their own engines; they are fast enough to skip caching.
        let special = match mode {
            Mode::PixelArt => Some(crate::pixelart::vectorize(&self.original, s)),
            Mode::LineArt => Some(crate::centerline::vectorize(&self.original, s)),
            _ => None,
        };
        // A sprite too large for the pixel-art engine falls back to the illustration engine
        // when the automatic mode picked it.
        let special = special.filter(|r| s.mode != Mode::Auto || r.is_ok());
        if let Some(r) = special {
            let mut doc = r?;
            c.step(Stage::Done)?;
            doc.refresh_stats();
            doc.stats.millis = t0.elapsed().as_millis() as u64;
            return Ok(doc);
        }
        if self
            .prepared
            .as_ref()
            .is_none_or(|p| p.max_side != s.max_side)
        {
            let src = match s.max_side {
                Some(m) => self.original.fit_within(m),
                None => self.original.clone(),
            };
            let feat = features(&src);
            let purity = purity(&feat, src.w as usize, src.h as usize);
            self.prepared = Some(Prepared {
                max_side: s.max_side,
                src,
                feat,
                purity,
            });
            self.segmented = None;
            self.fitted = None;
        }
        let p = self.prepared.as_ref().expect("prepared");
        let (w, h) = (p.src.w as usize, p.src.h as usize);
        let n = (w * h) as f64;

        let photo = mode == Mode::Photo;
        let seg_key = (s.detail.to_bits(), s.colors.clone(), s.gradients, photo);
        if self.segmented.as_ref().is_none_or(|g| g.key != seg_key) {
            c.step(Stage::Palette)?;
            let d = s.detail;
            let mut pal: Vec<Feat> = match &s.colors {
                // At most 256 distinct colours: segmentation cost grows with the palette and
                // colour numbers are 16-bit.
                Colors::Fixed(list) if !list.is_empty() => {
                    let mut uniq: Vec<[u8; 3]> = Vec::new();
                    for c in list {
                        if uniq.len() == 256 {
                            break;
                        }
                        if !uniq.contains(c) {
                            uniq.push(*c);
                        }
                    }
                    uniq.iter()
                        .map(|&rgb| {
                            let l = color::srgb8_to_oklab(rgb);
                            [l[0], l[1], l[2], 1.0]
                        })
                        .collect()
                }
                other => {
                    let max_colors = match other {
                        Colors::Max(k) => (*k).max(1) as usize,
                        _ => 256,
                    };
                    let o = PaletteOpts {
                        min_sep: lerp(0.14, 0.03, d) * tune("pal.min_sep", 1.0) as f32,
                        min_support: (n * logl(1e-3, 5e-6, d) * tune("pal.min_support", 1.0))
                            .max(4.0) as f32,
                        max_colors,
                    };
                    estimate(&p.feat, &p.purity.pure, &o)
                }
            };
            c.step(Stage::Segment)?;
            let so = SegOpts {
                lambda: lerp(2.4, 0.4, d)
                    * tune("seg.lambda", 1.0) as f32
                    * if photo {
                        tune("photo.lambda", 0.5) as f32
                    } else {
                        1.0
                    },
                tau: p.purity.tau,
                min_area: (n
                    * logl(3e-4, 1e-6, d)
                    * tune("seg.min_area", 1.0)
                    * if photo {
                        tune("photo.min_area", 0.25)
                    } else {
                        1.0
                    })
                .max(lerp(4.0, 1.0, d) as f64)
                .round() as u32,
            };
            let mut seg = segment(&p.feat, w, h, &pal, &so);
            // A flat shape close in colour to part of a gradient shares its palette colour:
            // cut it out along its edge (photos have colours enough; a chosen palette is kept).
            if s.gradients && !photo && s.colors == Colors::Auto {
                let step = ((p.purity.tau - 0.04) * tune("seg.edge_tau", 2.0) as f32)
                    .max(tune("seg.edge", 0.025) as f32);
                seg = split_by_edges(&p.feat, seg, &mut pal, step, so.min_area);
            }
            let (region, nreg, paint, reg_label) = if s.gradients {
                let noise = p.purity.tau * 100.0 * 0.5;
                let m = gradient::merge(
                    &p.feat,
                    &seg,
                    &GradOpts {
                        soft: (3.0 + 1.5 * noise) * tune("grad.soft", 1.0) as f32,
                        tol: lerp(3.15, 1.35, d) * tune("grad.tol", 1.0) as f32,
                    },
                );
                gradient::ramp_edges(
                    &p.feat,
                    &mut seg,
                    &m.region,
                    &m.paint,
                    &m.label,
                    &pal,
                    p.purity.tau,
                );
                (m.region, m.nreg, m.paint, m.label)
            } else {
                (
                    seg.region.clone(),
                    seg.regions.len(),
                    vec![None; seg.regions.len()],
                    seg.regions.iter().map(|r| r.label).collect(),
                )
            };
            c.step(Stage::Trace)?;
            let topo = build(&region, nreg, w, h, &seg.diag);
            self.segmented = Some(Segmented {
                key: seg_key,
                pal,
                seg,
                region,
                reg_label,
                paint,
                topo,
            });
            self.fitted = None;
        }
        let g = self.segmented.as_ref().expect("segmented");

        let fit_key = (
            s.smoothness.to_bits(),
            s.corners.to_bits(),
            s.geometric,
            s.refine,
        );
        if self.fitted.as_ref().is_none_or(|f| f.key != fit_key) {
            c.step(Stage::Fit)?;
            let o = FitOpts {
                tol: logl(0.2, 1.5, s.smoothness) * tune("fit.tol", 1.0),
                corner_angle: lerp(120.0, 35.0, s.corners).to_radians() as f64
                    * tune("fit.corner", 1.0),
                smooth: lerp(0.25, 2.5, s.smoothness) as f64 * tune("fit.smooth", 1.0),
            };
            let mut curves = fit_all(&g.topo, &g.seg, &o);
            let rounds = match s.refine {
                Refine::Off => 0,
                Refine::Fast => 2,
                Refine::Best => 6,
            };
            crate::refine::refine(&mut curves, &g.topo, &g.seg, &o, rounds, |r| {
                g.pal[g.reg_label[r as usize] as usize]
            });
            if s.geometric {
                crate::snap::snap(&mut curves, w, h, &g.topo.regions, o.tol);
            }
            self.fitted = Some(Fitted {
                key: fit_key,
                curves,
            });
        }
        let f = self.fitted.as_ref().expect("fitted");
        c.step(Stage::Done)?;

        let mut doc = assemble(g, &f.curves, s, (w, h), (self.original.w, self.original.h));
        doc.stats.millis = t0.elapsed().as_millis() as u64;
        Ok(doc)
    }
}

/// Applies the source→output scale to gradient geometry.
fn scale_paint(p: &Paint, a: Affine) -> Paint {
    match p {
        Paint::Solid(c) => Paint::Solid(*c),
        Paint::Linear { p0, p1, stops } => Paint::Linear {
            p0: a * *p0,
            p1: a * *p1,
            stops: stops.clone(),
        },
        Paint::Radial { c, r, stops } => {
            let k = a.as_coeffs();
            Paint::Radial {
                c: a * *c,
                r: r * 0.5 * (k[0].abs() + k[3].abs()),
                stops: stops.clone(),
            }
        }
    }
}

/// Regions removed by the background option: those of the most common border colour that
/// touch the border.
fn background_regions(g: &Segmented, w: usize, h: usize) -> Vec<bool> {
    let seg = &g.seg;
    let mut count = vec![0usize; g.pal.len()];
    let mut touches = vec![false; g.reg_label.len()];
    let border = (0..w)
        .flat_map(|x| [x, (h - 1) * w + x])
        .chain((0..h).flat_map(|y| [y * w, y * w + w - 1]));
    for i in border {
        count[seg.label[i] as usize] += 1;
        touches[g.region[i] as usize] = true;
    }
    let bg = (0..count.len()).max_by_key(|&k| count[k]).unwrap_or(0) as u16;
    g.reg_label
        .iter()
        .zip(&touches)
        .map(|(&l, &t)| t && l == bg)
        .collect()
}

fn assemble(
    g: &Segmented,
    curves: &crate::fit::Fitted,
    s: &Settings,
    (w, h): (usize, usize),
    (ow, oh): (u32, u32),
) -> VectorDoc {
    let nreg = g.reg_label.len();
    let mut hidden: Vec<bool> = g
        .reg_label
        .iter()
        .map(|&l| g.pal[l as usize][3] < 0.02)
        .collect();
    if s.background == Background::Remove {
        for (hd, b) in hidden.iter_mut().zip(background_regions(g, w, h)) {
            *hd |= b;
        }
    }
    // Region adjacency, to know whether a hole contains something that is not drawn.
    let mut adj: Vec<Vec<u32>> = vec![Vec::new(); nreg];
    for c in &g.topo.curves {
        if c.left != OUT && c.right != OUT {
            adj[c.left as usize].push(c.right);
            adj[c.right as usize].push(c.left);
        }
    }
    let hole_has_hidden = |r: usize, lp: &crate::topo::Loop| -> bool {
        let mut stack: Vec<u32> = lp
            .parts
            .iter()
            .map(|&(ci, _)| {
                let c = &g.topo.curves[ci as usize];
                if c.left == r as u32 { c.right } else { c.left }
            })
            .filter(|&x| x != OUT)
            .collect();
        let mut seen = std::collections::HashSet::new();
        while let Some(x) = stack.pop() {
            if x == r as u32 || !seen.insert(x) {
                continue;
            }
            if hidden[x as usize] {
                return true;
            }
            stack.extend(adj[x as usize].iter().copied());
        }
        false
    };

    let scale = Affine::scale_non_uniform(ow as f64 / w as f64, oh as f64 / h as f64);
    let (sx, sy) = (scale.as_coeffs()[0], scale.as_coeffs()[3]);
    let tol = logl(0.2, 1.5, s.smoothness);
    // Stacked mode only: there a shape drawn later hides the completed part.
    let done = if s.stacking == Stacking::Stacked {
        crate::complete::complete(&g.topo, &g.region, &curves.segs, &hidden, tol)
    } else {
        vec![None; nreg]
    };
    // Bounding box and pixel count of each region, for lines of constant width.
    let mut bbox = vec![(usize::MAX, usize::MAX, 0usize, 0usize, 0usize); nreg];
    if s.stacking == Stacking::Stacked {
        for (i, &rg) in g.region.iter().enumerate() {
            let (x, y) = (i % w, i / w);
            let b = &mut bbox[rg as usize];
            (b.0, b.1, b.2, b.3, b.4) = (b.0.min(x), b.1.min(y), b.2.max(x), b.3.max(y), b.4 + 1);
        }
    }
    // A solid region that is a long band of constant width becomes its stroked centre line.
    let as_stroke = |r: usize, loops: &[crate::topo::Loop]| -> Option<(BezPath, f64)> {
        if !matches!(g.paint[r], None | Some(Paint::Solid(_))) {
            return None;
        }
        let runs: Vec<Vec<Point>> = loops
            .iter()
            .flat_map(|lp| lp.parts.iter())
            .map(|&(ci, _)| crate::complete::curve_points(&curves.segs[ci as usize]))
            .collect();
        let len: f64 = runs
            .iter()
            .map(|p| p.windows(2).map(|q| q[0].distance(q[1])).sum::<f64>())
            .sum();
        let (x0, y0, x1, y1, n) = bbox[r];
        let wid = 2.0 * n as f64 / len.max(1.0);
        // Long enough that the shape of its ends (round here) matters little.
        if wid > 24.0 || len < 20.0 * wid {
            return None;
        }
        let (x0, y0) = (x0.saturating_sub(2), y0.saturating_sub(2));
        let (x1, y1) = ((x1 + 3).min(w), (y1 + 3).min(h));
        let (cw, ch) = (x1 - x0, y1 - y0);
        let lab = g.reg_label[r];
        let mut mask = vec![false; cw * ch];
        let mut cov = vec![0f32; cw * ch];
        for yy in 0..ch {
            for xx in 0..cw {
                let (i, k) = ((y0 + yy) * w + x0 + xx, yy * cw + xx);
                if g.region[i] as usize == r {
                    mask[k] = true;
                    cov[k] = g.seg.own[i];
                } else if g.seg.partner[i] == lab {
                    cov[k] = 1.0 - g.seg.own[i];
                }
            }
        }
        let o = Vec2::new(x0 as f64, y0 as f64);
        let local: Vec<Point> = runs.iter().flatten().map(|&p| p - o).collect();
        let (mut p, wd) =
            crate::centerline::region_stroke(&mask, cov, (cw, ch), &local, s, tol.max(0.5))?;
        p.apply_affine(Affine::translate(o));
        Some((p, wd))
    };
    // Stacked mode: where two shapes meet, the one drawn first runs half a pixel under the
    // other. Abutting anti-aliased edges otherwise let what lies below show through as a thin
    // line along every shared boundary (each edge covers its pixel only in part).
    let area = |r: usize| g.topo.regions[r].loops.first().map_or(0.0, |l| l.area);
    let opaque = |r: usize| g.paint[r].is_some() || g.pal[g.reg_label[r] as usize][3] >= 0.99;
    let under = |r: usize, ci: u32| -> Option<f64> {
        let c = &g.topo.curves[ci as usize];
        let (o, sign) = if c.left == r as u32 {
            (c.right, 1.0)
        } else {
            (c.left, -1.0)
        };
        if s.stacking != Stacking::Stacked || o == OUT {
            return None;
        }
        let o_ = o as usize;
        let later = area(o_) < area(r) || (area(o_) == area(r) && o_ > r);
        (later && !hidden[o_] && opaque(r) && opaque(o_)).then_some(sign * 0.5)
    };
    let mut items: Vec<(f64, usize, Vec<u32>, Shape)> = (0..nreg)
        .into_par_iter()
        .filter(|&r| !hidden[r])
        .filter_map(|r| {
            let loops = &g.topo.regions[r].loops;
            let outer = loops.first()?;
            let mut path = BezPath::new();
            loop_path_with(&mut path, &outer.parts, |ci| {
                let segs = &curves.segs[ci as usize];
                match under(r, ci) {
                    Some(d) => (Cow::Owned(offset_segs(segs, d)), true),
                    None => (Cow::Borrowed(&segs[..]), false),
                }
            });
            let mut holes = 0;
            for lp in &loops[1..] {
                if s.stacking == Stacking::Cutouts || hole_has_hidden(r, lp) {
                    loop_path(&mut path, &lp.parts, &curves.segs);
                    holes += 1;
                }
            }
            // A single closed curve with no hole drawn is exactly its primitive.
            let mut prim = match (outer.parts.as_slice(), holes) {
                ([(ci, _)], 0) => curves.prims[*ci as usize],
                _ => None,
            };
            let mut fronts = Vec::new();
            let mut cut = None;
            if holes == 0
                && let Some(cp) = &done[r]
            {
                // A difference keeps its traced outline; a whole figure takes the exact one.
                if cp.cut.is_none() {
                    let segs = prim_segs(cp.prim, tol);
                    path = BezPath::new();
                    path.move_to(segs[0].start());
                    for sg in segs {
                        push_seg(&mut path, sg);
                    }
                    path.close_path();
                }
                prim = Some(cp.prim);
                cut = cp.cut;
                fronts = cp.fronts.clone();
            }
            let mut line = None;
            if s.stacking == Stacking::Stacked
                && holes == 0
                && prim.is_none()
                && done[r].is_none()
                && let Some((p, wd)) = as_stroke(r, loops)
            {
                path = p;
                line = Some(wd * (sx * sy).sqrt());
            }
            path.apply_affine(scale);
            let prim = prim.and_then(|p| p.scaled(sx, sy));
            let cut = cut.and_then(|p| p.scaled(sx, sy));
            // A difference whose cut did not survive scaling is no longer exact.
            let prim = if cut.is_none() && done[r].as_ref().is_some_and(|c| c.cut.is_some()) {
                None
            } else {
                prim
            };
            let fill = match &g.paint[r] {
                Some(p) => scale_paint(p, scale),
                None => Paint::Solid(feat_to_rgba(&g.pal[g.reg_label[r] as usize])),
            };
            let (fill, stroke) = match (line, &fill) {
                (Some(wd), Paint::Solid(c)) => (
                    None,
                    Some(Stroke {
                        width: wd as f32,
                        color: *c,
                    }),
                ),
                _ => (Some(fill), None),
            };
            Some((
                outer.area,
                r,
                fronts,
                Shape {
                    path,
                    fill,
                    stroke,
                    prim,
                    cut,
                },
            ))
        })
        .collect();
    items.sort_by(|a, b| b.0.total_cmp(&a.0));
    // A completed shape goes just below the first of the shapes that hide part of it.
    for _ in 0..3 {
        let mut moved = false;
        for k in 0..items.len() {
            if items[k].2.is_empty() {
                continue;
            }
            let first = items
                .iter()
                .position(|it| items[k].2.contains(&(it.1 as u32)));
            if let Some(f) = first
                && f < k
            {
                let it = items.remove(k);
                items.insert(f, it);
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
    let mut palette: Vec<[u8; 4]> = Vec::new();
    for f in &g.pal {
        let c = feat_to_rgba(f);
        if c[3] > 0 && !palette.contains(&c) {
            palette.push(c);
        }
    }
    let mut doc = VectorDoc {
        w: ow,
        h: oh,
        shapes: items.into_iter().map(|x| x.3).collect(),
        palette,
        ..Default::default()
    };
    doc.refresh_stats();
    doc
}
