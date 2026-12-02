//! Pixel-art mode: "Depixelizing Pixel Art" (Kopf & Lischinski, SIGGRAPH 2011), written from the
//! paper. Every source pixel is one cell.
//!
//! 1. Similarity graph: each pixel is linked to its 8 neighbours when their YUV difference stays
//!    under the paper's thresholds (transparent cells are only similar to each other).
//! 2. Crossing diagonals in 2×2 blocks: a fully connected block loses both diagonals; otherwise the
//!    curves, sparse-pixels and islands heuristics vote, the loser is removed (both on a tie).
//! 3. Reshaped cells (the paper's simplified Voronoi diagram): a lattice corner crossed by a kept
//!    diagonal splits into two vertices a quarter pixel away, so diagonal neighbours share an edge.
//! 4. Visible boundaries (between cells of different colours) are chained into curves, cut at
//!    junctions, at the image border and at sharp corners (90° turns between long straight runs).
//! 5. Each curve becomes a quadratic B-spline whose control points (the cell vertices) are
//!    optimised: total turning (∫|κ|ds of the spline, i.e. the sum of the control polygon's turn
//!    angles) plus a small position term, with a bounded displacement. End points do not move.
//! 6. Each colour region is filled by the curves around it; a curve is shared by its two sides
//!    (forward on one, reversed on the other), so neighbouring shapes never leave a gap.

use crate::color::linear_to_srgb;
use crate::doc::{Paint, Shape, VectorDoc};
use crate::{Error, Raster, Settings};
use kurbo::{BezPath, Line, ParamCurve, PathSeg, Point, QuadBez, Vec2};
use rayon::prelude::*;
use std::collections::HashMap;
use std::time::Instant;

/// Largest accepted side: pixel art is vectorised at its native resolution.
pub const MAX_SIDE: u32 = 1024;
/// Region of transparent cells and of the outside of the image (never drawn).
const NONE: u32 = u32::MAX;
/// Neighbour offsets; bit `d` of a node mask is the edge towards `DIRS[d]`, `(d + 4) % 8` the
/// opposite direction.
const DIRS: [(i32, i32); 8] = [
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
    (-1, -1),
    (0, -1),
    (1, -1),
];
const E: usize = 0;
const SE: usize = 1;
const S: usize = 2;
const SW: usize = 3;
/// Shortest control polygon edge allowed while optimising.
const MIN_EDGE2: f64 = 0.05 * 0.05;
/// Weight of the position term |p − p0|⁴ against the turning angles (radians): moving 0.2 px is
/// almost free, 0.4 px costs about half a radian.
const W_POS: f64 = 20.0;
/// Closest a curve may come to a pixel centre while optimising.
const MARGIN: f64 = 0.12;

type Px = (i32, i32);

/// Cell colour as 8-bit sRGB + alpha; transparent cells (alpha < 0.5) are all `[0; 4]`.
fn key(p: [f32; 4]) -> [u8; 4] {
    if p[3] < 0.5 {
        return [0; 4];
    }
    [
        linear_to_srgb(p[0]),
        linear_to_srgb(p[1]),
        linear_to_srgb(p[2]),
        (p[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
    ]
}

/// The paper's similarity test: |ΔY| ≤ 48, |ΔU| ≤ 7, |ΔV| ≤ 6 on 8-bit YUV.
fn similar(a: [u8; 4], b: [u8; 4]) -> bool {
    if (a[3] == 0) != (b[3] == 0) {
        return false;
    }
    if a[3] == 0 {
        return true;
    }
    let yuv = |c: [u8; 4]| {
        let (r, g, b) = (c[0] as f32, c[1] as f32, c[2] as f32);
        [
            0.299 * r + 0.587 * g + 0.114 * b,
            -0.169 * r - 0.331 * g + 0.5 * b,
            0.5 * r - 0.419 * g - 0.081 * b,
        ]
    };
    let (p, q) = (yuv(a), yuv(b));
    (p[0] - q[0]).abs() <= 48.0 && (p[1] - q[1]).abs() <= 7.0 && (p[2] - q[2]).abs() <= 6.0
}

/// Similarity graph: one 8-bit neighbour mask per pixel.
struct Graph {
    w: i32,
    h: i32,
    m: Vec<u8>,
}

impl Graph {
    fn new(keys: &[[u8; 4]], w: i32, h: i32) -> Self {
        let mut g = Graph {
            w,
            h,
            m: vec![0; keys.len()],
        };
        for y in 0..h {
            for x in 0..w {
                for d in [E, SE, S, SW] {
                    let (nx, ny) = (x + DIRS[d].0, y + DIRS[d].1);
                    if (0..w).contains(&nx)
                        && ny < h
                        && similar(keys[g.at((x, y))], keys[g.at((nx, ny))])
                    {
                        g.set(x, y, d, true);
                    }
                }
            }
        }
        g
    }

    #[inline]
    fn at(&self, p: Px) -> usize {
        (p.1 * self.w + p.0) as usize
    }

    #[inline]
    fn has(&self, x: i32, y: i32, d: usize) -> bool {
        self.m[self.at((x, y))] >> d & 1 == 1
    }

    fn set(&mut self, x: i32, y: i32, d: usize, on: bool) {
        let (a, b) = (self.at((x, y)), self.at((x + DIRS[d].0, y + DIRS[d].1)));
        let (ba, bb) = (1u8 << d, 1u8 << ((d + 4) % 8));
        if on {
            self.m[a] |= ba;
            self.m[b] |= bb;
        } else {
            self.m[a] &= !ba;
            self.m[b] &= !bb;
        }
    }

    #[inline]
    fn valence(&self, p: Px) -> u32 {
        self.m[self.at(p)].count_ones()
    }

    fn neighbours(&self, p: Px) -> impl Iterator<Item = Px> + '_ {
        let m = self.m[self.at(p)];
        (0..8)
            .filter(move |d| m >> d & 1 == 1)
            .map(move |d| (p.0 + DIRS[d].0, p.1 + DIRS[d].1))
    }

    /// Removes the diagonals of fully connected 2×2 blocks, then resolves the remaining crossings
    /// with the paper's three heuristics (votes computed on the same graph, applied together).
    fn resolve_crossings(&mut self) {
        let (w, h) = (self.w, self.h);
        let mut crossings = Vec::new();
        for y in 0..h - 1 {
            for x in 0..w - 1 {
                if !(self.has(x, y, SE) && self.has(x + 1, y, SW)) {
                    continue;
                }
                if self.has(x, y, E)
                    && self.has(x, y, S)
                    && self.has(x + 1, y, S)
                    && self.has(x, y + 1, E)
                {
                    self.set(x, y, SE, false);
                    self.set(x + 1, y, SW, false);
                } else {
                    crossings.push((x, y));
                }
            }
        }
        let votes: Vec<i64> = crossings
            .par_iter()
            .map(|&(x, y)| self.vote(x, y))
            .collect();
        for (&(x, y), v) in crossings.iter().zip(votes) {
            if v <= 0 {
                self.set(x, y, SE, false);
            }
            if v >= 0 {
                self.set(x + 1, y, SW, false);
            }
        }
    }

    /// Weight of the TL–BR diagonal minus that of the TR–BL one in block (x, y).
    fn vote(&self, x: i32, y: i32) -> i64 {
        let (tl, tr, bl, br) = ((x, y), (x + 1, y), (x, y + 1), (x + 1, y + 1));
        // Curves: the diagonal lying on the longer curve wins by the length difference.
        let mut v = self.curve_len(tl, br) as i64 - self.curve_len(tr, bl) as i64;
        // Sparse pixels: the smaller component in an 8×8 window wins by the size difference.
        v += self.component(x, y, tr) as i64 - self.component(x, y, tl) as i64;
        // Islands: keep a diagonal whose removal would leave a pixel unconnected.
        if self.valence(tl) == 1 || self.valence(br) == 1 {
            v += 5;
        }
        if self.valence(tr) == 1 || self.valence(bl) == 1 {
            v -= 5;
        }
        v
    }

    /// Length (in edges) of the curve through edge a–b: followed through valence-2 pixels.
    fn curve_len(&self, a: Px, b: Px) -> u32 {
        let mut len = 1;
        for (from, start) in [(a, b), (b, a)] {
            let (mut prev, mut cur) = (from, start);
            while self.valence(cur) == 2 {
                let Some(next) = self.neighbours(cur).find(|&n| n != prev) else {
                    break;
                };
                len += 1;
                if next == a || next == b {
                    return len; // closed loop
                }
                (prev, cur) = (cur, next);
            }
        }
        len
    }

    /// Pixels connected to `seed` inside the 8×8 window centred on block (bx, by).
    fn component(&self, bx: i32, by: i32, seed: Px) -> u32 {
        let (x0, y0) = ((bx - 3).max(0), (by - 3).max(0));
        let (x1, y1) = ((bx + 4).min(self.w - 1), (by + 4).min(self.h - 1));
        let slot = |p: Px| ((p.1 - y0) * 8 + p.0 - x0) as usize;
        let mut seen = [false; 64];
        let mut stack = vec![seed];
        seen[slot(seed)] = true;
        let mut n = 0;
        while let Some(p) = stack.pop() {
            n += 1;
            for q in self.neighbours(p) {
                if (x0..=x1).contains(&q.0) && (y0..=y1).contains(&q.1) && !seen[slot(q)] {
                    seen[slot(q)] = true;
                    stack.push(q);
                }
            }
        }
        n
    }

    /// Colour regions: pixels of identical colour joined by graph edges. Returns the region per
    /// pixel (`NONE` for transparent cells), the colour and the pixel count of each region.
    fn regions(&self, keys: &[[u8; 4]]) -> (Vec<u32>, Vec<[u8; 4]>, Vec<usize>) {
        fn find(p: &mut [u32], mut i: u32) -> u32 {
            while p[i as usize] != i {
                p[i as usize] = p[p[i as usize] as usize];
                i = p[i as usize];
            }
            i
        }
        let n = keys.len();
        let mut parent: Vec<u32> = (0..n as u32).collect();
        for y in 0..self.h {
            for x in 0..self.w {
                let i = self.at((x, y));
                for d in [E, SE, S, SW] {
                    if !self.has(x, y, d) {
                        continue;
                    }
                    let j = self.at((x + DIRS[d].0, y + DIRS[d].1));
                    if keys[i] == keys[j] && keys[i][3] > 0 {
                        let (a, b) = (find(&mut parent, i as u32), find(&mut parent, j as u32));
                        parent[a.max(b) as usize] = a.min(b);
                    }
                }
            }
        }
        let mut id = vec![NONE; n];
        let mut region = vec![NONE; n];
        let (mut colours, mut counts) = (Vec::new(), Vec::new());
        for i in 0..n {
            if keys[i][3] == 0 {
                continue;
            }
            let r = find(&mut parent, i as u32) as usize;
            if id[r] == NONE {
                id[r] = colours.len() as u32;
                colours.push(keys[i]);
                counts.push(0);
            }
            region[i] = id[r];
            counts[id[r] as usize] += 1;
        }
        (region, colours, counts)
    }
}

/// Reshaped cell graph. Lattice corner (cx, cy) has vertex ids `2c` and `2c + 1` (c = corner
/// index); the second exists only where a diagonal crosses the corner.
struct Lattice {
    w: i32,
    h: i32,
    /// Per corner: 0 = no diagonal, 1 = TL–BR kept, 2 = TR–BL kept.
    diag: Vec<u8>,
}

impl Lattice {
    fn new(g: &Graph) -> Self {
        let (w, h) = (g.w, g.h);
        let mut diag = vec![0u8; ((w + 1) * (h + 1)) as usize];
        for y in 0..h - 1 {
            for x in 0..w - 1 {
                let c = ((y + 1) * (w + 1) + x + 1) as usize;
                if g.has(x, y, SE) {
                    diag[c] = 1;
                } else if g.has(x + 1, y, SW) {
                    diag[c] = 2;
                }
            }
        }
        Lattice { w, h, diag }
    }

    #[inline]
    fn corner(&self, cx: i32, cy: i32) -> u32 {
        (cy * (self.w + 1) + cx) as u32
    }

    /// Vertex of corner (cx, cy) ending the side shared by the axis neighbours `p` and `q`: on a
    /// split corner, the vertex on the side of whichever of them is not on the kept diagonal.
    fn side_vertex(&self, cx: i32, cy: i32, p: Px, q: Px) -> u32 {
        let c = self.corner(cx, cy);
        // Free pixels: TR (vertex 0) and BL (1) for TL–BR; TL (0) and BR (1) for TR–BL.
        let first = match self.diag[c as usize] {
            1 => (cx, cy - 1),
            2 => (cx - 1, cy - 1),
            _ => return 2 * c,
        };
        if p == first || q == first {
            2 * c
        } else {
            2 * c + 1
        }
    }

    fn pos(&self, v: u32) -> Point {
        let c = (v / 2) as i32;
        let (cx, cy) = ((c % (self.w + 1)) as f64, (c / (self.w + 1)) as f64);
        let (dx, dy) = match (self.diag[c as usize], v % 2) {
            (1, 0) => (0.25, -0.25),
            (1, _) => (-0.25, 0.25),
            (2, 0) => (-0.25, -0.25),
            (2, _) => (0.25, 0.25),
            _ => (0.0, 0.0),
        };
        Point::new(cx + dx, cy + dy)
    }

    fn on_border(&self, v: u32) -> bool {
        let c = (v / 2) as i32;
        let (cx, cy) = (c % (self.w + 1), c / (self.w + 1));
        cx == 0 || cy == 0 || cx == self.w || cy == self.h
    }
}

/// A boundary edge a→b with region `l` on its positive side (cross(b − a, p − a) > 0).
#[derive(Clone, Copy)]
struct Edge {
    a: u32,
    b: u32,
    l: u32,
    r: u32,
}

/// All cell sides that separate two different regions (transparent and outside count as one).
fn boundary_edges(lat: &Lattice, region: &[u32]) -> Vec<Edge> {
    let (w, h) = (lat.w, lat.h);
    let reg = |p: Px| {
        if p.0 < 0 || p.1 < 0 || p.0 >= w || p.1 >= h {
            NONE
        } else {
            region[(p.1 * w + p.0) as usize]
        }
    };
    let centre = |p: Px| Point::new(p.0 as f64 + 0.5, p.1 as f64 + 0.5);
    let mut out = Vec::new();
    let mut push = |a: u32, b: u32, p: Px, q: Px| {
        let (rp, rq) = (reg(p), reg(q));
        if rp == rq {
            return;
        }
        let (pa, pb) = (lat.pos(a), lat.pos(b));
        out.push(if (pb - pa).cross(centre(p) - pa) > 0.0 {
            Edge { a, b, l: rp, r: rq }
        } else {
            Edge {
                a: b,
                b: a,
                l: rp,
                r: rq,
            }
        });
    };
    for y in 0..h {
        for x in 0..=w {
            let (p, q) = ((x - 1, y), (x, y));
            push(
                lat.side_vertex(x, y, p, q),
                lat.side_vertex(x, y + 1, p, q),
                p,
                q,
            );
        }
    }
    for y in 0..=h {
        for x in 0..w {
            let (p, q) = ((x, y - 1), (x, y));
            push(
                lat.side_vertex(x, y, p, q),
                lat.side_vertex(x + 1, y, p, q),
                p,
                q,
            );
        }
    }
    for cy in 1..h {
        for cx in 1..w {
            let c = lat.corner(cx, cy);
            let (p, q) = match lat.diag[c as usize] {
                1 => ((cx - 1, cy - 1), (cx, cy)),
                2 => ((cx, cy - 1), (cx - 1, cy)),
                _ => continue,
            };
            push(2 * c, 2 * c + 1, p, q);
        }
    }
    out
}

/// A run of boundary between two fixed vertices (or a closed run), region `l` on its positive side.
struct Chain {
    v: Vec<u32>,
    closed: bool,
    l: u32,
    r: u32,
}

/// Chains edges through vertices where exactly two edges of the same pair of regions meet.
fn chains(lat: &Lattice, edges: &[Edge]) -> Vec<Chain> {
    let nv = lat.diag.len() * 2;
    let mut start = vec![0u32; nv + 1];
    for e in edges {
        start[e.a as usize + 1] += 1;
        start[e.b as usize + 1] += 1;
    }
    for i in 0..nv {
        start[i + 1] += start[i];
    }
    let mut fill = start.clone();
    let mut adj = vec![0u32; edges.len() * 2];
    for (i, e) in edges.iter().enumerate() {
        for v in [e.a, e.b] {
            adj[fill[v as usize] as usize] = i as u32;
            fill[v as usize] += 1;
        }
    }
    let inc = |v: u32| &adj[start[v as usize] as usize..start[v as usize + 1] as usize];
    let pair = |e: &Edge| (e.l.min(e.r), e.l.max(e.r));
    let fixed: Vec<bool> = (0..nv as u32)
        .map(|v| {
            let i = inc(v);
            i.len() != 2
                || pair(&edges[i[0] as usize]) != pair(&edges[i[1] as usize])
                || lat.on_border(v)
        })
        .collect();

    let mut used = vec![false; edges.len()];
    let walk = |from: u32, e0: u32, used: &mut [bool]| {
        let e = edges[e0 as usize];
        let (l, r) = if e.a == from { (e.l, e.r) } else { (e.r, e.l) };
        let (mut v, mut cur, mut ce) = (vec![from], from, e0);
        loop {
            used[ce as usize] = true;
            let ed = edges[ce as usize];
            let nx = if ed.a == cur { ed.b } else { ed.a };
            if nx == from && !fixed[from as usize] {
                return Chain {
                    v,
                    closed: true,
                    l,
                    r,
                };
            }
            v.push(nx);
            if fixed[nx as usize] {
                break;
            }
            let i = inc(nx);
            ce = if i[0] == ce { i[1] } else { i[0] };
            cur = nx;
        }
        Chain {
            v,
            closed: false,
            l,
            r,
        }
    };
    let mut out = Vec::new();
    for v in 0..nv as u32 {
        if fixed[v as usize] {
            for &e in inc(v) {
                if !used[e as usize] {
                    out.push(walk(v, e, &mut used));
                }
            }
        }
    }
    for e in 0..edges.len() {
        if !used[e] {
            out.push(walk(edges[e].a, e as u32, &mut used));
        }
    }
    out
}

/// A sharp corner: chain vertices `s..=e` (cyclic on a closed chain) collapse into `at`.
struct Corner {
    s: usize,
    e: usize,
    at: Point,
}

/// Sharp corners: two straight runs at least `run_min` long meeting at 80° or more, either at
/// one vertex or through edges shorter than a pixel that all turn the same way. The reshaped
/// cells cut a convex corner by a quarter pixel wherever the other side is diagonally connected
/// (the L pattern); the corner is put back where the two runs meet. A staircase alternates its
/// turns between unit runs and is never a corner.
fn find_corners(p: &[Point], closed: bool, run_min: f64) -> Vec<Corner> {
    const SHORT: f64 = 0.9;
    let n = p.len();
    let dir = |i: usize| p[(i + 1) % n] - p[i];
    let prev = |i: usize| if closed { (i + n - 1) % n } else { i - 1 };
    let straight = |u: Vec2, v: Vec2| u.cross(v).abs() < 1e-9 && u.dot(v) > 0.0;
    let range = if closed { 0..n } else { 1..n - 1 };
    // Run boundaries: the joints, plus both ends of an open chain. Run r: b[r] → b[r + 1].
    let mut b: Vec<usize> = range.filter(|&i| !straight(dir(prev(i)), dir(i))).collect();
    if !closed {
        b.insert(0, 0);
        b.push(n - 1);
    }
    let k = b.len();
    let runs = if closed { k } else { k - 1 };
    let len = |r: usize| (p[b[(r + 1) % k]] - p[b[r]]).hypot();
    let mut out = Vec::new();
    for a in 0..runs {
        if len(a) < run_min {
            continue;
        }
        // Skip short runs up to the next long one.
        let mut m = a + 1;
        let found = loop {
            if (!closed && m >= runs) || (closed && m % runs == a) {
                break false;
            }
            let l = len(m % runs);
            if l >= run_min {
                break true;
            }
            if l >= SHORT {
                break false;
            }
            m += 1;
        };
        if !found {
            continue;
        }
        let (da, db) = (dir(b[a]), dir(b[m % runs]));
        let cross = da.cross(db);
        if cross.atan2(da.dot(db)).abs() < 80f64.to_radians()
            || !((a + 1)..=m).all(|j| {
                let i = b[j % k];
                dir(prev(i)).cross(dir(i)) * cross > 0.0
            })
        {
            continue;
        }
        let (s, e) = (b[(a + 1) % k], b[m % k]);
        let at = if s == e {
            p[s]
        } else {
            let x = p[s] + da * ((p[e] - p[s]).cross(db) / cross);
            if (x - p[s]).hypot() > 1.5 || (x - p[e]).hypot() > 1.5 {
                continue;
            }
            x
        };
        out.push(Corner { s, e, at });
    }
    out.sort_by_key(|c| c.s);
    out
}

/// A curve to fit: vertex ids (to chain pieces), control points, regions on each side.
struct Piece {
    v: Vec<u32>,
    p: Vec<Point>,
    closed: bool,
    l: u32,
    r: u32,
}

/// Cuts chains at their corners; each corner becomes one vertex (the id of its first vertex,
/// placed where the runs meet) shared by the two pieces it separates.
fn pieces(lat: &Lattice, chains: Vec<Chain>, run_min: f64) -> Vec<Piece> {
    let mut out = Vec::new();
    for c in chains {
        let pts: Vec<Point> = c.v.iter().map(|&v| lat.pos(v)).collect();
        let corners = find_corners(&pts, c.closed, run_min);
        if corners.is_empty() {
            out.push(Piece {
                v: c.v,
                p: pts,
                closed: c.closed,
                l: c.l,
                r: c.r,
            });
            continue;
        }
        let n = c.v.len();
        // A closed chain starts on its first corner.
        let first = if c.closed { corners[0].s } else { 0 };
        let (mut v, mut p, mut cuts) = (Vec::new(), Vec::new(), Vec::new());
        let (mut i, mut next) = (0, 0);
        while i < n {
            let idx = (first + i) % n;
            if next < corners.len() && corners[next].s == idx {
                cuts.push(v.len());
                v.push(c.v[idx]);
                p.push(corners[next].at);
                i += (corners[next].e + n - idx) % n + 1;
                next += 1;
            } else {
                v.push(c.v[idx]);
                p.push(pts[idx]);
                i += 1;
            }
        }
        if c.closed {
            v.push(v[0]);
            p.push(p[0]);
        } else {
            cuts.insert(0, 0);
        }
        cuts.push(v.len() - 1);
        for w in cuts.windows(2) {
            out.push(Piece {
                v: v[w[0]..=w[1]].to_vec(),
                p: p[w[0]..=w[1]].to_vec(),
                closed: false,
                l: c.l,
                r: c.r,
            });
        }
    }
    out
}

/// Turning angle at `b`; a degenerate edge costs more than any real turn.
#[inline]
fn turn(a: Point, b: Point, c: Point) -> f64 {
    let (u, v) = (b - a, c - b);
    if u.hypot2() < MIN_EDGE2 || v.hypot2() < MIN_EDGE2 {
        return 10.0;
    }
    u.cross(v).atan2(u.dot(v)).powi(2)
}

/// Energy of the part of the spline that control point `i` influences.
fn local_energy(p: &[Point], p0: &[Point], i: usize, closed: bool) -> f64 {
    let n = p.len() as isize;
    let mut e = W_POS * (p[i] - p0[i]).hypot2().powi(2);
    for j in [i as isize - 1, i as isize, i as isize + 1] {
        if !closed && (j < 1 || j >= n - 1) {
            continue;
        }
        let at = |k: isize| p[k.rem_euclid(n) as usize];
        e += turn(at(j - 1), at(j), at(j + 1));
    }
    e
}

/// Spline segment `j` of control points `p` (see [`spline`]).
fn segment(p: &[Point], j: usize, closed: bool) -> QuadBez {
    let n = p.len();
    if closed {
        let (a, c) = (p[(j + n - 1) % n], p[(j + 1) % n]);
        return QuadBez::new(a.midpoint(p[j]), p[j], p[j].midpoint(c));
    }
    let a = if j == 1 {
        p[0]
    } else {
        p[j - 1].midpoint(p[j])
    };
    let b = if j == n - 2 {
        p[n - 1]
    } else {
        p[j].midpoint(p[j + 1])
    };
    QuadBez::new(a, p[j], b)
}

/// True when the spline segments that control point `i` shapes keep clear of every pixel centre,
/// so each cell keeps its own colour at its centre whatever the smoothing.
fn clear_of_centres(p: &[Point], i: usize, closed: bool) -> bool {
    let n = p.len();
    for j in [i as isize - 1, i as isize, i as isize + 1] {
        let j = if closed {
            j.rem_euclid(n as isize) as usize
        } else if j < 1 || j >= n as isize - 1 {
            continue;
        } else {
            j as usize
        };
        let q = segment(p, j, closed);
        for k in 0..=8 {
            let pt = q.eval(k as f64 / 8.0);
            let c = Point::new(pt.x.floor() + 0.5, pt.y.floor() + 0.5);
            if (pt - c).hypot2() < MARGIN * MARGIN {
                return false;
            }
        }
    }
    true
}

/// Pattern search on each free control point, displacement bounded by `dmax`.
fn optimise(p0: &[Point], closed: bool, dmax: f64) -> Vec<Point> {
    let mut p = p0.to_vec();
    let n = p.len();
    if dmax <= 0.0 || n < 3 {
        return p;
    }
    let free = if closed { 0..n } else { 1..n - 1 };
    let d = std::f64::consts::FRAC_1_SQRT_2;
    let dirs = [
        Vec2::new(1.0, 0.0),
        Vec2::new(d, d),
        Vec2::new(0.0, 1.0),
        Vec2::new(-d, d),
        Vec2::new(-1.0, 0.0),
        Vec2::new(-d, -d),
        Vec2::new(0.0, -1.0),
        Vec2::new(d, -d),
    ];
    for step in [0.12, 0.06, 0.03, 0.015] {
        for _ in 0..3 {
            let mut moved = false;
            for i in free.clone() {
                let (mut best, mut at) = (local_energy(&p, p0, i, closed), p[i]);
                let orig = p[i];
                for dv in dirs {
                    let c = orig + dv * step;
                    if (c - p0[i]).hypot() > dmax {
                        continue;
                    }
                    p[i] = c;
                    let e = local_energy(&p, p0, i, closed);
                    if e < best - 1e-12 && clear_of_centres(&p, i, closed) {
                        (best, at) = (e, c);
                    }
                }
                p[i] = at;
                moved |= at != orig;
            }
            if !moved {
                break;
            }
        }
    }
    p
}

/// Appends a segment, turning flat quadratics into lines and merging collinear lines.
fn push_seg(out: &mut Vec<PathSeg>, s: PathSeg) {
    let flat = |a: Point, b: Point, c: Point| {
        let (u, v) = (b - a, c - b);
        u.cross(v).abs() <= 1e-9 * u.hypot() * v.hypot() && u.dot(v) >= 0.0
    };
    let s = match s {
        PathSeg::Quad(q) if flat(q.p0, q.p1, q.p2) => PathSeg::Line(Line::new(q.p0, q.p2)),
        s => s,
    };
    if let (Some(PathSeg::Line(l)), PathSeg::Line(m)) = (out.last_mut(), s)
        && flat(l.p0, l.p1, m.p1)
    {
        l.p1 = m.p1;
        return;
    }
    out.push(s);
}

/// Quadratic B-spline of control points `p`: clamped (through the end points) when open,
/// periodic when closed.
fn spline(p: &[Point], closed: bool) -> Vec<PathSeg> {
    let n = p.len();
    if !closed && n == 2 {
        return vec![PathSeg::Line(Line::new(p[0], p[1]))];
    }
    let mut out = Vec::new();
    let range = if closed { 0..n } else { 1..n - 1 };
    for j in range {
        push_seg(&mut out, PathSeg::Quad(segment(p, j, closed)));
    }
    out
}

fn start(s: &PathSeg) -> Point {
    match s {
        PathSeg::Line(l) => l.p0,
        PathSeg::Quad(q) => q.p0,
        PathSeg::Cubic(c) => c.p0,
    }
}

/// Closed sub-path from segments (the last one ends where the first starts).
fn emit(path: &mut BezPath, segs: &mut Vec<PathSeg>) {
    // A loop starting in the middle of a straight side: join its two halves.
    if segs.len() > 2
        && let (Some(&PathSeg::Line(last)), PathSeg::Line(first)) = (segs.last(), segs[0])
    {
        let mut s = vec![PathSeg::Line(last)];
        push_seg(&mut s, PathSeg::Line(first));
        if s.len() == 1 {
            segs[0] = s[0];
            segs.pop();
        }
    }
    let Some(first) = segs.first() else { return };
    path.move_to(start(first));
    for s in segs {
        match s {
            PathSeg::Line(l) => path.line_to(l.p1),
            PathSeg::Quad(q) => path.quad_to(q.p1, q.p2),
            PathSeg::Cubic(c) => path.curve_to(c.p1, c.p2, c.p3),
        }
    }
    path.close_path();
}

/// Path of one region: its pieces (reversed where it lies on their negative side) chained into
/// loops; any decomposition gives the same non-zero fill.
fn region_path(items: &[(usize, bool)], pieces: &[Piece], segs: &[Vec<PathSeg>]) -> BezPath {
    let ends = |&(k, rev): &(usize, bool)| {
        let v = &pieces[k].v;
        let (a, b) = (v[0], v[v.len() - 1]);
        if rev { (b, a) } else { (a, b) }
    };
    let mut path = BezPath::new();
    let mut from: HashMap<u32, Vec<usize>> = HashMap::new();
    for (i, it) in items.iter().enumerate() {
        if pieces[it.0].closed {
            let mut s = Vec::new();
            add(&mut s, &segs[it.0], it.1);
            emit(&mut path, &mut s);
        } else {
            from.entry(ends(it).0).or_default().push(i);
        }
    }
    let mut used = vec![false; items.len()];
    for i0 in 0..items.len() {
        if used[i0] || pieces[items[i0].0].closed {
            continue;
        }
        let first = ends(&items[i0]).0;
        let (mut s, mut i) = (Vec::new(), i0);
        loop {
            used[i] = true;
            add(&mut s, &segs[items[i].0], items[i].1);
            let end = ends(&items[i]).1;
            if end == first {
                break;
            }
            let next = from
                .get(&end)
                .and_then(|c| c.iter().copied().find(|&j| !used[j]));
            match next {
                Some(j) => i = j,
                None => break, // cannot happen on a valid subdivision
            }
        }
        emit(&mut path, &mut s);
    }
    path
}

fn add(out: &mut Vec<PathSeg>, segs: &[PathSeg], rev: bool) {
    if rev {
        for s in segs.iter().rev() {
            push_seg(out, s.reverse());
        }
    } else {
        for &s in segs {
            push_seg(out, s);
        }
    }
}

/// Two colours count as different for the grid search when their RGBA differ by more than
/// this in sum (absorbs light compression noise).
const GRID_DIFF: u32 = 24;

fn differ(a: [u8; 4], b: [u8; 4]) -> bool {
    (0..4).map(|k| a[k].abs_diff(b[k]) as u32).sum::<u32>() > GRID_DIFF
}

/// Block grid of a sprite enlarged by an integer factor (nearest neighbour): `(k, x0, y0)`,
/// blocks of k×k pixels starting at `x0 + i·k`, `y0 + j·k` (`x0, y0` ∈ (−k, 0]: a block cut by
/// the image border starts outside). `None` when the image is not such an enlargement.
///
/// Every colour change along rows and columns must fall on block boundaries: k is the largest
/// factor (≤ 64) for which 99 % of the changes share one offset on each axis; the image must
/// then be reproduced by its block colours (98 % of the pixels).
pub fn upscale_grid(src: &Raster) -> Option<(usize, isize, isize)> {
    upscale_grid_keys(src, &keys(src))
}

/// Cell colours ([`key`]) of every pixel.
pub(crate) fn keys(src: &Raster) -> Vec<[u8; 4]> {
    src.px.par_iter().map(|&p| key(p)).collect()
}

/// [`upscale_grid`] with the cell colours already computed.
pub(crate) fn upscale_grid_keys(src: &Raster, keys: &[[u8; 4]]) -> Option<(usize, isize, isize)> {
    let (w, h) = (src.w as usize, src.h as usize);
    let mut hx = vec![0u32; w];
    let mut hy = vec![0u32; h];
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            if x > 0 && differ(keys[i], keys[i - 1]) {
                hx[x] += 1;
            }
            if y > 0 && differ(keys[i], keys[i - w]) {
                hy[y] += 1;
            }
        }
    }
    let (tx, ty) = (hx.iter().sum::<u32>(), hy.iter().sum::<u32>());
    if tx + ty < 8 {
        return None;
    }
    // Best offset of axis histogram `hist` for factor k, and whether it holds 99 % of changes.
    let offset = |hist: &[u32], total: u32, k: usize| -> Option<usize> {
        if total == 0 {
            return Some(0);
        }
        let mut per = vec![0u32; k];
        for (x, &c) in hist.iter().enumerate() {
            per[x % k] += c;
        }
        let (o, &best) = per.iter().enumerate().max_by_key(|p| p.1)?;
        (best as f64 >= 0.99 * total as f64).then_some(o)
    };
    let kmax = 64.min(w.min(h) / 2);
    let (k, ox, oy) = (2..=kmax)
        .rev()
        .find_map(|k| Some((k, offset(&hx, tx, k)?, offset(&hy, ty, k)?)))?;
    // A drawing made of a few large blocks (a square, two bars) fits a coarse grid by chance:
    // an enlarged sprite has boundaries at three positions or more on each axis that has any,
    // and some detail one block wide.
    let lines = |hist: &[u32], o: usize| -> Vec<usize> {
        (0..hist.len())
            .filter(|&x| hist[x] > 0 && x % k == o)
            .collect()
    };
    let (lx, ly) = (lines(&hx, ox), lines(&hy, oy));
    let one_block = |l: &[usize]| l.windows(2).any(|p| p[1] - p[0] == k);
    if (tx > 0 && lx.len() < 3) || (ty > 0 && ly.len() < 3) || !(one_block(&lx) || one_block(&ly)) {
        return None;
    }
    let x0 = if ox == 0 { 0 } else { ox as isize - k as isize };
    let y0 = if oy == 0 { 0 } else { oy as isize - k as isize };
    let small = downsample(src, k, x0, y0);
    let good = (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            let cx = ((x as isize - x0) / k as isize) as u32;
            let cy = ((y as isize - y0) / k as isize) as u32;
            !differ(keys[y * w + x], key(small.at(cx, cy)))
        })
        .count();
    (good as f64 >= 0.98 * (w * h) as f64).then_some((k, x0, y0))
}

/// One pixel per block: the centre of the block's visible part.
fn downsample(src: &Raster, k: usize, x0: isize, y0: isize) -> Raster {
    let (w, h) = (src.w as isize, src.h as isize);
    let k = k as isize;
    let (nw, nh) = ((w - x0 + k - 1) / k, (h - y0 + k - 1) / k);
    let centre = |c: isize, o: isize, n: isize| -> u32 {
        let (a, b) = ((o + c * k).max(0), (o + (c + 1) * k).min(n));
        ((a + b - 1) / 2) as u32
    };
    let mut px = Vec::with_capacity((nw * nh) as usize);
    for cy in 0..nh {
        for cx in 0..nw {
            px.push(src.at(centre(cx, x0, w), centre(cy, y0, h)));
        }
    }
    Raster {
        w: nw as u32,
        h: nh as u32,
        px,
    }
}

/// Vectorises a pixel-art sprite: one cell per source pixel, or per block when the image is an
/// integer enlargement of a sprite ([`upscale_grid`]); the result keeps source coordinates.
///
/// `s.smoothness` bounds how far the curve control points may move (0 = plain B-splines of the
/// cell outlines); `s.corners` sets how long the straight runs around a 90° turn must be for it to
/// stay sharp. Colours are kept exactly (no palette reduction); transparent cells are not drawn.
pub fn vectorize(src: &Raster, s: &Settings) -> Result<VectorDoc, Error> {
    let Some((k, x0, y0)) = upscale_grid(src) else {
        return vectorize_cells(src, s);
    };
    let t0 = Instant::now();
    let mut doc = vectorize_cells(&downsample(src, k, x0, y0), s)?;
    let a = kurbo::Affine::translate((x0 as f64, y0 as f64)) * kurbo::Affine::scale(k as f64);
    // Blocks cut by the image border are traced whole: bring their outer side back onto the
    // border (outlines meet the border along straight cell sides, so clamping is exact there).
    let clamp = |p: Point| {
        let p = a * p;
        Point::new(p.x.clamp(0.0, src.w as f64), p.y.clamp(0.0, src.h as f64))
    };
    for sh in &mut doc.shapes {
        for el in sh.path.elements_mut() {
            *el = match *el {
                kurbo::PathEl::MoveTo(p) => kurbo::PathEl::MoveTo(clamp(p)),
                kurbo::PathEl::LineTo(p) => kurbo::PathEl::LineTo(clamp(p)),
                kurbo::PathEl::QuadTo(p, q) => kurbo::PathEl::QuadTo(clamp(p), clamp(q)),
                kurbo::PathEl::CurveTo(p, q, r) => {
                    kurbo::PathEl::CurveTo(clamp(p), clamp(q), clamp(r))
                }
                kurbo::PathEl::ClosePath => kurbo::PathEl::ClosePath,
            };
        }
    }
    doc.w = src.w;
    doc.h = src.h;
    doc.stats.millis = t0.elapsed().as_millis() as u64;
    Ok(doc)
}

/// "Sharp pixels": every region of one colour is its exact outline on the pixel grid (straight
/// lines between the turns), so the render matches the source pixel for pixel.
fn vectorize_sharp(src: &Raster, keys: &[[u8; 4]]) -> Result<VectorDoc, Error> {
    let (w, h) = (src.w as usize, src.h as usize);
    let mut index: HashMap<[u8; 4], usize> = HashMap::new();
    let mut colours: Vec<[u8; 4]> = Vec::new();
    let label: Vec<usize> = keys
        .iter()
        .map(|&k| {
            *index.entry(k).or_insert_with(|| {
                colours.push(k);
                colours.len() - 1
            })
        })
        .collect();
    // Colour numbers are 16-bit: more colours than that is a photo, not pixel art.
    if colours.len() > u16::MAX as usize + 1 {
        return Err(Error::Unsupported(format!(
            "{} colours is too many for sharp pixels: use the photo mode",
            colours.len()
        )));
    }
    let label: Vec<u16> = label.into_iter().map(|l| l as u16).collect();
    // Lightness only breaks ties at diagonal pairs of pixels (darker joined first).
    let pal: Vec<crate::palette::Feat> = colours
        .iter()
        .map(|c| {
            let l = (c[0] as f32 * 0.3 + c[1] as f32 * 0.59 + c[2] as f32 * 0.11) / 255.0;
            [l, 0.0, 0.0, 1.0]
        })
        .collect();
    let (region, nreg, diag) = crate::segment::regions_of(&label, w, h, &pal);
    let topo = crate::topo::build(&region, nreg, w, h, &diag);
    let segs: Vec<Vec<PathSeg>> = topo
        .curves
        .par_iter()
        .map(|c| {
            let mut v: Vec<Point> = c
                .pts
                .iter()
                .map(|&(x, y)| Point::new(x as f64, y as f64))
                .collect();
            let turn = |a: Point, b: Point, c: Point| (b - a).cross(c - b).abs() > 1e-9;
            if c.closed {
                // Start on a corner so that no side is split in two.
                let n = v.len();
                if let Some(s) = (0..n).find(|&i| turn(v[(i + n - 1) % n], v[i], v[(i + 1) % n])) {
                    v.rotate_left(s);
                }
                v.push(v[0]);
            }
            let mut keep = vec![v[0]];
            for i in 1..v.len() - 1 {
                if turn(v[i - 1], v[i], v[i + 1]) {
                    keep.push(v[i]);
                }
            }
            keep.push(v[v.len() - 1]);
            keep.windows(2)
                .map(|p| PathSeg::Line(Line::new(p[0], p[1])))
                .collect()
        })
        .collect();
    let mut area = vec![0usize; nreg];
    let mut reg_label = vec![0u16; nreg];
    for (i, &r) in region.iter().enumerate() {
        area[r as usize] += 1;
        reg_label[r as usize] = label[i];
    }
    let mut order: Vec<usize> = (0..nreg)
        .filter(|&r| colours[reg_label[r] as usize][3] != 0)
        .collect();
    order.sort_by_key(|&r| std::cmp::Reverse(area[r]));
    let mut doc = VectorDoc {
        w: src.w,
        h: src.h,
        ..Default::default()
    };
    doc.shapes = order
        .iter()
        .map(|&r| {
            let mut path = BezPath::new();
            for lp in &topo.regions[r].loops {
                crate::fit::loop_path(&mut path, &lp.parts, &segs);
            }
            Shape {
                path,
                fill: Some(Paint::Solid(colours[reg_label[r] as usize])),
                stroke: None,
                prim: None,
                cut: None,
            }
        })
        .collect();
    let mut per_colour = vec![0usize; colours.len()];
    for (&l, &k) in label.iter().zip(keys) {
        if k[3] != 0 {
            per_colour[l as usize] += 1;
        }
    }
    let mut pal_order: Vec<usize> = (0..colours.len()).filter(|&c| per_colour[c] > 0).collect();
    pal_order.sort_by_key(|&c| (std::cmp::Reverse(per_colour[c]), colours[c]));
    doc.palette = pal_order.into_iter().map(|c| colours[c]).collect();
    Ok(doc)
}

fn vectorize_cells(src: &Raster, s: &Settings) -> Result<VectorDoc, Error> {
    let t0 = Instant::now();
    if src.w > MAX_SIDE || src.h > MAX_SIDE {
        return Err(Error::Unsupported(format!(
            "pixel art larger than {MAX_SIDE}×{MAX_SIDE} ({}×{}): use the illustration mode",
            src.w, src.h
        )));
    }
    let mut doc = VectorDoc {
        w: src.w,
        h: src.h,
        ..Default::default()
    };
    if src.is_empty() {
        return Ok(doc);
    }
    let (w, h) = (src.w as i32, src.h as i32);
    let keys: Vec<[u8; 4]> = src.px.par_iter().map(|&p| key(p)).collect();
    if s.sharp_pixels {
        let mut doc = vectorize_sharp(src, &keys)?;
        doc.refresh_stats();
        doc.stats.millis = t0.elapsed().as_millis() as u64;
        return Ok(doc);
    }
    let mut g = Graph::new(&keys, w, h);
    g.resolve_crossings();
    let (region, colours, counts) = g.regions(&keys);
    let lat = Lattice::new(&g);
    let edges = boundary_edges(&lat, &region);
    let run_min = 4.0 - 3.0 * s.corners.clamp(0.0, 1.0) as f64;
    let pieces = pieces(&lat, chains(&lat, &edges), run_min);
    let dmax = 0.7 * s.smoothness.clamp(0.0, 1.0) as f64;
    let segs: Vec<Vec<PathSeg>> = pieces
        .par_iter()
        .map(|pc| spline(&optimise(&pc.p, pc.closed, dmax), pc.closed))
        .collect();

    let mut items: Vec<Vec<(usize, bool)>> = vec![Vec::new(); colours.len()];
    for (k, pc) in pieces.iter().enumerate() {
        if pc.l != NONE {
            items[pc.l as usize].push((k, false));
        }
        if pc.r != NONE {
            items[pc.r as usize].push((k, true));
        }
    }
    let paths: Vec<BezPath> = items
        .par_iter()
        .map(|it| region_path(it, &pieces, &segs))
        .collect();
    let mut order: Vec<usize> = (0..colours.len()).collect();
    order.sort_by_key(|&r| std::cmp::Reverse(counts[r]));
    doc.shapes = order
        .iter()
        .map(|&r| Shape {
            path: paths[r].clone(),
            fill: Some(Paint::Solid(colours[r])),
            stroke: None,
            prim: None,
            cut: None,
        })
        .collect();
    let mut per_colour: HashMap<[u8; 4], usize> = HashMap::new();
    for (c, n) in colours.iter().zip(&counts) {
        *per_colour.entry(*c).or_default() += n;
    }
    let mut palette: Vec<([u8; 4], usize)> = per_colour.into_iter().collect();
    palette.sort_by_key(|&(c, n)| (std::cmp::Reverse(n), c));
    doc.palette = palette.into_iter().map(|(c, _)| c).collect();
    doc.refresh_stats();
    doc.stats.millis = t0.elapsed().as_millis() as u64;
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::{PathEl, Shape as _};

    const WHITE: [u8; 4] = [255, 255, 255, 255];
    const BLACK: [u8; 4] = [0, 0, 0, 255];

    fn grid(rows: &[&str], pal: &[(char, [u8; 4])]) -> Raster {
        let (w, h) = (rows[0].len() as u32, rows.len() as u32);
        let mut bytes = Vec::new();
        for r in rows {
            assert_eq!(r.len() as u32, w);
            for ch in r.chars() {
                let c = pal.iter().find(|p| p.0 == ch).expect("palette").1;
                bytes.extend_from_slice(&c);
            }
        }
        Raster::from_rgba8(w, h, &bytes)
    }

    fn run(src: &Raster) -> VectorDoc {
        vectorize(src, &Settings::default()).expect("vectorize")
    }

    /// Sum of the signed areas and the sign of every shape (all loops share one orientation).
    fn total_area(doc: &VectorDoc) -> f64 {
        let total: f64 = doc.shapes.iter().map(|s| s.path.area()).sum();
        for s in &doc.shapes {
            assert!(s.path.area() * total > 0.0, "shape oriented the wrong way");
        }
        total.abs()
    }

    fn subpaths(p: &BezPath) -> usize {
        p.elements()
            .iter()
            .filter(|e| matches!(e, PathEl::MoveTo(_)))
            .count()
    }

    #[test]
    fn checkerboard_gives_four_cells() {
        for pal in [
            [('a', BLACK), ('b', WHITE), ('c', WHITE), ('d', BLACK)],
            [
                ('a', [200, 0, 0, 255]),
                ('b', [0, 160, 0, 255]),
                ('c', [0, 0, 200, 255]),
                ('d', [230, 200, 0, 255]),
            ],
        ] {
            let doc = run(&grid(&["ab", "cd"], &pal));
            assert_eq!(doc.shapes.len(), 4);
            assert!((total_area(&doc) - 4.0).abs() < 0.04);
        }
    }

    #[test]
    fn diagonal_line_is_one_shape() {
        let rows: Vec<String> = (0..8)
            .map(|y| (0..8).map(|x| if x == y { 'k' } else { '.' }).collect())
            .collect();
        let rows: Vec<&str> = rows.iter().map(|s| s.as_str()).collect();
        let doc = run(&grid(&rows, &[('k', BLACK), ('.', WHITE)]));
        let black: Vec<&Shape> = doc
            .shapes
            .iter()
            .filter(|s| s.fill == Some(Paint::Solid(BLACK)))
            .collect();
        assert_eq!(black.len(), 1);
        assert_eq!(subpaths(&black[0].path), 1);
        assert!((total_area(&doc) - 64.0).abs() < 1e-6);
    }

    fn circle() -> Raster {
        let rows: Vec<String> = (0..16)
            .map(|y| {
                (0..16)
                    .map(|x| {
                        let (dx, dy) = (x as f64 + 0.5 - 8.0, y as f64 + 0.5 - 8.0);
                        if dx * dx + dy * dy <= 6.5 * 6.5 {
                            'o'
                        } else {
                            '.'
                        }
                    })
                    .collect()
            })
            .collect();
        let rows: Vec<&str> = rows.iter().map(|s| s.as_str()).collect();
        grid(&rows, &[('o', [200, 40, 60, 255]), ('.', WHITE)])
    }

    #[test]
    fn circle_has_no_staircase_and_keeps_cell_colours() {
        let src = circle();
        let doc = run(&src);
        assert_eq!(doc.shapes.len(), 2);
        for s in &doc.shapes {
            // The disc, and the white background with the disc as its hole.
            let want = if s.fill == Some(Paint::Solid(WHITE)) {
                2
            } else {
                1
            };
            assert_eq!(subpaths(&s.path), want);
            for seg in s.path.segments() {
                let (a, b, ctrl) = match seg {
                    PathSeg::Line(l) => (l.p0, l.p1, l.p0),
                    PathSeg::Quad(q) => (q.p0, q.p2, q.p1),
                    PathSeg::Cubic(c) => (c.p0, c.p3, c.p1),
                };
                let d = b - a;
                let axis = (d.x.abs() < 1e-9 && (ctrl.x - a.x).abs() < 1e-9)
                    || (d.y.abs() < 1e-9 && (ctrl.y - a.y).abs() < 1e-9);
                assert!(
                    !(axis && (d.hypot() - 1.0).abs() < 1e-6),
                    "stair step {seg:?}"
                );
            }
        }
        assert!((total_area(&doc) - 256.0).abs() < 1e-6);
        for smoothness in [0.0, 0.5, 1.0] {
            let s = Settings {
                smoothness,
                ..Default::default()
            };
            assert_centres(&src, &vectorize(&src, &s).unwrap());
        }
    }

    /// `src` enlarged k times (nearest neighbour), minus `crop` pixels on the left and top.
    fn enlarge(src: &Raster, k: u32, crop: u32) -> Raster {
        let (w, h) = (src.w * k - crop, src.h * k - crop);
        let px = (0..h)
            .flat_map(|y| (0..w).map(move |x| ((x + crop) / k, (y + crop) / k)))
            .map(|(x, y)| src.at(x, y))
            .collect();
        Raster { w, h, px }
    }

    #[test]
    fn enlarged_sprite_is_traced_on_its_blocks() {
        let src = circle();
        assert_eq!(upscale_grid(&src), None);
        let native = run(&src);
        let area = total_area(&native);
        for (k, crop) in [(2, 0), (3, 1), (4, 0), (5, 2), (8, 3)] {
            let big = enlarge(&src, k, crop);
            let x0 = if crop == 0 { 0 } else { -(crop as isize) };
            assert_eq!(
                upscale_grid(&big),
                Some((k as usize, x0, x0)),
                "×{k} crop {crop}"
            );
            let doc = run(&big);
            assert_eq!(doc.shapes.len(), native.shapes.len());
            assert_eq!((doc.w, doc.h), (big.w, big.h));
            assert!((total_area(&doc) - (big.w * big.h) as f64).abs() < 1e-6 * area);
            let (a, b) = (
                doc.shapes[1].path.bounding_box(),
                native.shapes[1].path.bounding_box(),
            );
            assert!((a.x0 - (b.x0 * k as f64 - crop as f64)).abs() < 1e-9);
        }
    }

    #[test]
    fn sharp_pixels_are_exact_grid_polygons() {
        let s = Settings {
            sharp_pixels: true,
            ..Default::default()
        };
        for src in [circle(), enlarge(&circle(), 3, 1)] {
            let doc = vectorize(&src, &s).unwrap();
            assert_eq!(doc.shapes.len(), 2);
            assert!((total_area(&doc) - (src.w * src.h) as f64).abs() < 1e-9);
            for seg in doc.shapes.iter().flat_map(|s| s.path.segments()) {
                let PathSeg::Line(l) = seg else {
                    panic!("not a line: {seg:?}")
                };
                assert!(
                    l.p0.x == l.p1.x || l.p0.y == l.p1.y,
                    "not on the grid: {l:?}"
                );
            }
            assert_centres(&src, &doc);
        }
        let flat = vectorize(&Raster::filled(7, 3, [9, 99, 199, 255]), &s).unwrap();
        assert_eq!(flat.stats.nodes, 5);
        // Diagonal pixels and a transparent background.
        let doc = vectorize(
            &grid(
                &["x...", ".x..", "..xx", "...."],
                &[('.', [0, 0, 0, 0]), ('x', BLACK)],
            ),
            &s,
        )
        .unwrap();
        assert_eq!(doc.shapes.len(), 1);
        assert!((total_area(&doc) - 4.0).abs() < 1e-9);
    }

    /// The render shows each cell's own colour at its centre (opaque sources).
    fn assert_centres(src: &Raster, doc: &VectorDoc) {
        // Odd scale: rendered pixel (k·x + k/2) is centred on the cell centre.
        let k = 9u32;
        let pm = crate::render::render(doc, k as f32, Some([0, 0, 0, 0]));
        let want = src.to_rgba8();
        for y in 0..src.h {
            for x in 0..src.w {
                let c = pm.pixel(x * k + k / 2, y * k + k / 2).unwrap().demultiply();
                let i = ((y * src.w + x) * 4) as usize;
                assert_eq!(
                    [c.red(), c.green(), c.blue(), c.alpha()],
                    want[i..i + 4],
                    "cell {x},{y}"
                );
            }
        }
    }

    #[test]
    fn square_keeps_sharp_corners() {
        let rows: Vec<String> = (0..10)
            .map(|y| {
                (0..10)
                    .map(|x| {
                        if (2..8).contains(&x) && (2..8).contains(&y) {
                            'k'
                        } else {
                            '.'
                        }
                    })
                    .collect()
            })
            .collect();
        let rows: Vec<&str> = rows.iter().map(|s| s.as_str()).collect();
        let doc = run(&grid(&rows, &[('k', BLACK), ('.', WHITE)]));
        let sq = doc
            .shapes
            .iter()
            .find(|s| s.fill == Some(Paint::Solid(BLACK)))
            .unwrap();
        // Four straight sides: move + 4 lines.
        assert_eq!(sq.path.elements().len(), 6, "{:?}", sq.path);
        assert!((sq.path.area().abs() - 36.0).abs() < 1e-9);
    }

    #[test]
    fn single_pixel_uniform_and_transparent() {
        let one = run(&Raster::filled(1, 1, [9, 99, 199, 255]));
        assert_eq!(one.shapes.len(), 1);
        assert!((total_area(&one) - 1.0).abs() < 1e-9);
        let flat = run(&Raster::filled(7, 3, [9, 99, 199, 255]));
        assert_eq!(flat.shapes.len(), 1);
        assert_eq!(flat.palette, vec![[9, 99, 199, 255]]);
        assert!((total_area(&flat) - 21.0).abs() < 1e-9);
        // Rectangle sides stay single lines.
        assert_eq!(flat.stats.nodes, 5);
        let clear = run(&Raster::filled(4, 4, [0, 0, 0, 0]));
        assert!(clear.shapes.is_empty());
        // A sprite on a transparent background: only the sprite is drawn.
        let sprite = run(&grid(
            &["....", ".xx.", ".xx.", "...."],
            &[('.', [0, 0, 0, 0]), ('x', BLACK)],
        ));
        assert_eq!(sprite.shapes.len(), 1);
        assert!(total_area(&sprite) > 2.0 && total_area(&sprite) < 4.5);
    }

    #[test]
    fn noisy_art_tiles_the_image_exactly() {
        let mut seed = 12345u32;
        let mut bytes = Vec::new();
        let pal = [
            [0, 0, 0, 255],
            [255, 255, 255, 255],
            [200, 30, 30, 255],
            [205, 35, 30, 255],
        ];
        for _ in 0..20 * 20 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            bytes.extend_from_slice(&pal[(seed % 4) as usize]);
        }
        let src = Raster::from_rgba8(20, 20, &bytes);
        for (smoothness, corners) in [(0.5, 0.5), (0.0, 0.0), (1.0, 1.0), (1.0, 0.0)] {
            let s = Settings {
                smoothness,
                corners,
                ..Default::default()
            };
            let doc = vectorize(&src, &s).unwrap();
            assert!((total_area(&doc) - 400.0).abs() < 1e-6);
            assert_centres(&src, &doc);
        }
    }

    #[test]
    fn too_large_is_refused() {
        let big = Raster::filled(MAX_SIDE + 1, 1, WHITE);
        assert!(matches!(
            vectorize(&big, &Settings::default()),
            Err(Error::Unsupported(_))
        ));
    }
}
