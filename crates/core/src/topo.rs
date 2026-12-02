//! Planar boundary graph of a region map.
//!
//! Boundaries run on the lattice of pixel corners (vertex (X, Y), 0..=w × 0..=h; pixel (x, y)
//! is the square [x, x+1] × [y, y+1], y pointing down). A vertex where three or more boundary
//! edges meet is a *node*; the image corners are nodes too. A *curve* is a maximal chain of unit
//! edges between two nodes (or a closed chain without any node). Each curve is traced once and
//! knows the region on its left and on its right, so neighbouring shapes share the exact same
//! fitted geometry and never leave gaps.
//!
//! Every region's boundary is then assembled as loops of curve traversals with the region on the
//! left; at a saddle vertex the turn depends on whether the region is joined diagonally there.

/// Region id used for the outside of the image.
pub const OUT: u32 = u32::MAX;

/// Directions, clockwise on screen (y down).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    E = 0,
    S = 1,
    W = 2,
    N = 3,
}

impl Dir {
    pub const ALL: [Dir; 4] = [Dir::E, Dir::S, Dir::W, Dir::N];
    #[inline]
    pub fn delta(self) -> (i32, i32) {
        match self {
            Dir::E => (1, 0),
            Dir::S => (0, 1),
            Dir::W => (-1, 0),
            Dir::N => (0, -1),
        }
    }
    #[inline]
    pub fn back(self) -> Dir {
        Dir::ALL[(self as usize + 2) % 4]
    }
}

#[derive(Clone, Debug)]
pub struct Curve {
    /// Lattice vertices, first to last (for a closed curve the first is not repeated).
    pub pts: Vec<(i32, i32)>,
    pub left: u32,
    pub right: u32,
    pub closed: bool,
}

/// A loop of curve traversals: (curve index, reversed).
#[derive(Clone, Debug, Default)]
pub struct Loop {
    pub parts: Vec<(u32, bool)>,
    /// Signed area on the lattice (positive for an outer boundary).
    pub area: f64,
}

#[derive(Clone, Debug, Default)]
pub struct RegionLoops {
    /// Outer boundary first, then holes.
    pub loops: Vec<Loop>,
}

#[derive(Clone, Debug)]
pub struct Topo {
    pub w: usize,
    pub h: usize,
    pub curves: Vec<Curve>,
    pub regions: Vec<RegionLoops>,
}

struct Grid<'a> {
    w: i32,
    h: i32,
    region: &'a [u32],
}

impl Grid<'_> {
    #[inline]
    fn id(&self, x: i32, y: i32) -> u32 {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            OUT
        } else {
            self.region[(y * self.w + x) as usize]
        }
    }
    /// (left, right) regions of the unit edge leaving (x, y) in direction d.
    #[inline]
    fn sides(&self, x: i32, y: i32, d: Dir) -> (u32, u32) {
        match d {
            Dir::E => (self.id(x, y - 1), self.id(x, y)),
            Dir::S => (self.id(x, y), self.id(x - 1, y)),
            Dir::W => (self.id(x - 1, y), self.id(x - 1, y - 1)),
            Dir::N => (self.id(x - 1, y - 1), self.id(x, y - 1)),
        }
    }
    #[inline]
    fn is_edge(&self, x: i32, y: i32, d: Dir) -> bool {
        let (a, b) = self.sides(x, y, d);
        a != b
    }
    fn degree(&self, x: i32, y: i32) -> usize {
        Dir::ALL.iter().filter(|&&d| self.is_edge(x, y, d)).count()
    }
    fn is_node(&self, x: i32, y: i32) -> bool {
        let deg = self.degree(x, y);
        deg >= 3 || (deg == 2 && (x == 0 || x == self.w) && (y == 0 || y == self.h))
    }
    /// Index of the undirected unit edge leaving (x, y) in direction d.
    #[inline]
    fn edge_index(&self, x: i32, y: i32, d: Dir) -> usize {
        let (w, h) = (self.w as usize, self.h as usize);
        let hcount = w * (h + 1);
        match d {
            Dir::E => y as usize * w + x as usize,
            Dir::W => y as usize * w + x as usize - 1,
            Dir::S => hcount + y as usize * (w + 1) + x as usize,
            Dir::N => hcount + (y as usize - 1) * (w + 1) + x as usize,
        }
    }
}

/// Builds curves and per-region loops. `diag` is the saddle decision per lattice corner
/// (see [`crate::segment::Seg::diag`]).
pub fn build(region: &[u32], nreg: usize, w: usize, h: usize, diag: &[u8]) -> Topo {
    let g = Grid {
        w: w as i32,
        h: h as i32,
        region,
    };
    let mut seen = vec![false; w * (h + 1) + (w + 1) * h];
    let mut curves: Vec<Curve> = Vec::new();

    let walk = |sx: i32, sy: i32, d0: Dir, seen: &mut Vec<bool>| -> Curve {
        let (left, right) = g.sides(sx, sy, d0);
        let mut pts = vec![(sx, sy)];
        let (mut x, mut y, mut d) = (sx, sy, d0);
        loop {
            seen[g.edge_index(x, y, d)] = true;
            let (dx, dy) = d.delta();
            x += dx;
            y += dy;
            if (x, y) == (sx, sy) {
                // Back at the start: a closed curve, or a loop hanging on a node (which then
                // ends at that node like any other curve).
                let closed = !g.is_node(sx, sy);
                if !closed {
                    pts.push((x, y));
                }
                return Curve {
                    pts,
                    left,
                    right,
                    closed,
                };
            }
            pts.push((x, y));
            if g.is_node(x, y) {
                return Curve {
                    pts,
                    left,
                    right,
                    closed: false,
                };
            }
            let back = d.back();
            d = *Dir::ALL
                .iter()
                .find(|&&nd| nd != back && g.is_edge(x, y, nd))
                .expect("degree-2 vertex has a continuation");
        }
    };

    // Curves starting at nodes.
    for y in 0..=h as i32 {
        for x in 0..=w as i32 {
            if !g.is_node(x, y) {
                continue;
            }
            for d in Dir::ALL {
                if g.is_edge(x, y, d) && !seen[g.edge_index(x, y, d)] {
                    let c = walk(x, y, d, &mut seen);
                    curves.push(c);
                }
            }
        }
    }
    // Closed curves without nodes: start from any unseen horizontal edge, heading East.
    for y in 0..=h as i32 {
        for x in 0..w as i32 {
            if g.is_edge(x, y, Dir::E) && !seen[g.edge_index(x, y, Dir::E)] {
                let c = walk(x, y, Dir::E, &mut seen);
                curves.push(c);
            }
        }
    }

    // Directed traversals with the region on the left, indexed by start vertex.
    struct Trav {
        curve: u32,
        rev: bool,
        start: (i32, i32),
        end: (i32, i32),
        first: Dir,
        last: Dir,
    }
    let dir_of = |a: (i32, i32), b: (i32, i32)| -> Dir {
        match (b.0 - a.0, b.1 - a.1) {
            (1, 0) => Dir::E,
            (0, 1) => Dir::S,
            (-1, 0) => Dir::W,
            _ => Dir::N,
        }
    };
    let mut per_region: Vec<Vec<Trav>> = (0..nreg).map(|_| Vec::new()).collect();
    for (ci, c) in curves.iter().enumerate() {
        let n = c.pts.len();
        let first = dir_of(c.pts[0], if n > 1 { c.pts[1] } else { c.pts[0] });
        let last = if c.closed {
            dir_of(c.pts[n - 1], c.pts[0])
        } else {
            dir_of(c.pts[n - 2], c.pts[n - 1])
        };
        let end = if c.closed { c.pts[0] } else { c.pts[n - 1] };
        if c.left != OUT {
            per_region[c.left as usize].push(Trav {
                curve: ci as u32,
                rev: false,
                start: c.pts[0],
                end,
                first,
                last,
            });
        }
        if c.right != OUT {
            per_region[c.right as usize].push(Trav {
                curve: ci as u32,
                rev: true,
                start: end,
                end: c.pts[0],
                first: last.back(),
                last: first.back(),
            });
        }
    }

    let joined = |r: u32, (x, y): (i32, i32)| -> bool {
        let k = diag
            .get(y as usize * (w + 1) + x as usize)
            .copied()
            .unwrap_or(0);
        (k == 1 && g.id(x - 1, y - 1) == r && g.id(x, y) == r)
            || (k == 2 && g.id(x, y - 1) == r && g.id(x - 1, y) == r)
    };

    let mut regions: Vec<RegionLoops> = Vec::with_capacity(nreg);
    for (r, travs) in per_region.iter().enumerate() {
        let r = r as u32;
        let mut used = vec![false; travs.len()];
        let mut by_start: std::collections::HashMap<(i32, i32), Vec<usize>> =
            std::collections::HashMap::new();
        for (i, t) in travs.iter().enumerate() {
            by_start.entry(t.start).or_default().push(i);
        }
        let mut loops = Vec::new();
        for s in 0..travs.len() {
            if used[s] {
                continue;
            }
            let mut lp = Loop::default();
            let mut cur = s;
            loop {
                used[cur] = true;
                lp.parts.push((travs[cur].curve, travs[cur].rev));
                let t = &travs[cur];
                if t.end == travs[s].start && curves[t.curve as usize].closed {
                    break;
                }
                let cands: Vec<usize> = by_start.get(&t.end).map_or(vec![], |v| {
                    v.iter().copied().filter(|&i| !used[i] || i == s).collect()
                });
                let next = if cands.len() <= 1 {
                    cands.first().copied()
                } else {
                    let heading = t.last as i32;
                    let pref: [i32; 3] = if joined(r, t.end) {
                        [1, 0, 3]
                    } else {
                        [3, 0, 1]
                    };
                    pref.iter().find_map(|&turn| {
                        cands
                            .iter()
                            .copied()
                            .find(|&i| (travs[i].first as i32 - heading).rem_euclid(4) == turn)
                    })
                };
                match next {
                    Some(n) if n == s => break,
                    Some(n) => cur = n,
                    None => break,
                }
            }
            lp.area = loop_area(&lp, &curves);
            loops.push(lp);
        }
        loops.sort_by(|a, b| b.area.total_cmp(&a.area));
        regions.push(RegionLoops { loops });
    }
    Topo {
        w,
        h,
        curves,
        regions,
    }
}

/// Signed lattice area of a loop (shoelace), positive for an outer boundary.
fn loop_area(lp: &Loop, curves: &[Curve]) -> f64 {
    let mut a = 0i64;
    for &(ci, rev) in &lp.parts {
        let c = &curves[ci as usize];
        let mut pts: Vec<(i32, i32)> = c.pts.clone();
        if c.closed {
            pts.push(c.pts[0]);
        }
        if rev {
            pts.reverse();
        }
        for p in pts.windows(2) {
            a += p[0].0 as i64 * p[1].1 as i64 - p[1].0 as i64 * p[0].1 as i64;
        }
    }
    // With the region on the left and y down, outer loops wind negatively in this formula.
    -(a as f64) / 2.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn topo(map: &[&str]) -> Topo {
        let h = map.len();
        let w = map[0].len();
        let mut ids = std::collections::HashMap::new();
        let mut region = Vec::new();
        for row in map {
            for ch in row.chars() {
                let n = ids.len() as u32;
                region.push(*ids.entry(ch).or_insert(n));
            }
        }
        build(&region, ids.len(), w, h, &vec![0; (w + 1) * (h + 1)])
    }

    #[test]
    fn island_has_outer_and_hole() {
        let t = topo(&["aaaa", "abba", "abba", "aaaa"]);
        assert_eq!(t.regions[0].loops.len(), 2);
        assert_eq!(t.regions[0].loops[0].area, 16.0);
        assert_eq!(t.regions[0].loops[1].area, -4.0);
        assert_eq!(t.regions[1].loops.len(), 1);
        assert_eq!(t.regions[1].loops[0].area, 4.0);
        // The island boundary is one shared closed curve.
        let shared: Vec<_> = t
            .curves
            .iter()
            .filter(|c| c.left != OUT && c.right != OUT)
            .collect();
        assert_eq!(shared.len(), 1);
        assert!(shared[0].closed);
    }

    #[test]
    fn areas_add_up_on_a_checkerboard() {
        let t = topo(&["abab", "baba", "abab"]);
        let total: f64 = t
            .regions
            .iter()
            .flat_map(|r| r.loops.iter())
            .map(|l| l.area)
            .sum();
        assert_eq!(total, 12.0);
        for r in &t.regions {
            assert!(r.loops.iter().all(|l| !l.parts.is_empty()));
        }
    }

    /// A ring touching another region at a single vertex: the ring's inner boundary starts
    /// and ends at that node.
    #[test]
    fn loop_hanging_on_a_node() {
        // x is enclosed by y and touches z at one corner: the curve around x starts and ends
        // at that corner node.
        let t = topo(&["yyyyy", "yxyyy", "yyzyy", "yyyyy"]);
        let areas: Vec<Vec<f64>> = t
            .regions
            .iter()
            .map(|r| r.loops.iter().map(|l| l.area).collect())
            .collect();
        // The two holes of y touch at the node: one figure-eight loop or two loops, both fill
        // the same way.
        assert_eq!(areas[0][0], 20.0);
        assert_eq!(areas[0][1..].iter().sum::<f64>(), -2.0);
        assert_eq!(&areas[1..], &[vec![1.0], vec![1.0]]);
        let hanging = t
            .curves
            .iter()
            .find(|c| !c.closed && c.pts.first() == c.pts.last())
            .expect("hanging curve");
        assert_eq!(hanging.pts.len(), 5);
    }

    #[test]
    fn three_regions_share_curves() {
        let t = topo(&["aabb", "aabb", "cccc"]);
        for (r, rl) in t.regions.iter().enumerate() {
            let a: f64 = rl.loops.iter().map(|l| l.area).sum();
            let expect = [4.0, 4.0, 4.0][r];
            assert_eq!(a, expect);
        }
        // a|b, a/c, b/c and border pieces: every shared curve has two real regions.
        assert_eq!(
            t.curves
                .iter()
                .filter(|c| c.left != OUT && c.right != OUT)
                .count(),
            3
        );
    }
}
