//! Binary skeleton: Euclidean distance transform (Felzenszwalb–Huttenlocher), Zhang–Suen
//! thinning with a final staircase clean-up, and the pixel graph of the skeleton.
//!
//! Thinning and graph work on a grid padded by one background pixel on every side, so that
//! neighbour look-ups never leave the buffer. `x = i % pw - 1`, `y = i / pw - 1`.

use std::collections::HashSet;
use std::sync::OnceLock;

/// Marks "no node" (pure loops have no end nodes).
pub(super) const NONE: usize = usize::MAX;

/// Squared distance standing for "no background yet"; small enough to stay exact in f64.
const FAR: f64 = 1e12;

/// Lower envelope of parabolas: 1-D squared distance transform of `f` into `d`.
fn edt_1d(f: &[f64], d: &mut [f64], v: &mut [usize], z: &mut [f64]) {
    let n = f.len();
    let sect = |q: usize, p: usize| {
        ((f[q] + (q * q) as f64) - (f[p] + (p * p) as f64)) / (2 * (q - p)) as f64
    };
    let mut k = 0;
    v[0] = 0;
    z[0] = f64::NEG_INFINITY;
    z[1] = f64::INFINITY;
    for q in 1..n {
        let mut s = sect(q, v[k]);
        while s <= z[k] {
            k -= 1;
            s = sect(q, v[k]);
        }
        k += 1;
        v[k] = q;
        z[k] = s;
        z[k + 1] = f64::INFINITY;
    }
    k = 0;
    for (q, dq) in d.iter_mut().enumerate().take(n) {
        while z[k + 1] < q as f64 {
            k += 1;
        }
        let t = q as f64 - v[k] as f64;
        *dq = t * t + f[v[k]];
    }
}

/// Distance from each ink pixel centre to the nearest background pixel centre (0 on
/// background). Pixels outside the image count as background.
pub(super) fn distance(ink: &[bool], w: usize, h: usize) -> Vec<f32> {
    let (pw, ph) = (w + 2, h + 2);
    let mut g = vec![0.0f64; pw * ph];
    for y in 0..h {
        for x in 0..w {
            if ink[y * w + x] {
                g[(y + 1) * pw + x + 1] = FAR;
            }
        }
    }
    let n = pw.max(ph);
    let (mut f, mut d) = (vec![0.0; n], vec![0.0; n]);
    let (mut v, mut z) = (vec![0usize; n], vec![0.0; n + 1]);
    for x in 0..pw {
        for y in 0..ph {
            f[y] = g[y * pw + x];
        }
        edt_1d(&f[..ph], &mut d[..ph], &mut v, &mut z);
        for y in 0..ph {
            g[y * pw + x] = d[y];
        }
    }
    for row in g.chunks_exact_mut(pw) {
        f[..pw].copy_from_slice(row);
        edt_1d(&f[..pw], &mut d[..pw], &mut v, &mut z);
        row.copy_from_slice(&d[..pw]);
    }
    let mut out = vec![0.0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            out[y * w + x] = g[(y + 1) * pw + x + 1].sqrt() as f32;
        }
    }
    out
}

/// Neighbour offsets in ring order N, NE, E, SE, S, SW, W, NW on a grid of width `pw`.
fn ring(pw: usize) -> [isize; 8] {
    let p = pw as isize;
    [-p, 1 - p, 1, p + 1, p, p - 1, -1, -p - 1]
}

/// Neighbourhood as a bit set, bit k = ring position k.
#[inline]
fn bits(img: &[u8], i: usize, r: &[isize; 8]) -> u8 {
    let mut b = 0;
    for (k, o) in r.iter().enumerate() {
        if img[i.wrapping_add_signed(*o)] != 0 {
            b |= 1 << k;
        }
    }
    b
}

struct Tables {
    /// Zhang–Suen deletion decision for sub-iterations 1 and 2.
    zs: [[bool; 256]; 2],
    /// Number of 8-connected components among the set neighbours.
    comps: [u8; 256],
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = Tables {
            zs: [[false; 256]; 2],
            comps: [0; 256],
        };
        for b in 0..256usize {
            let on = |k: usize| b >> (k % 8) & 1 == 1;
            let n = b.count_ones();
            let a = (0..8).filter(|&k| !on(k) && on(k + 1)).count();
            let base = (2..=6).contains(&n) && a == 1;
            t.zs[0][b] = base && !(on(0) && on(2) && on(4)) && !(on(2) && on(4) && on(6));
            t.zs[1][b] = base && !(on(0) && on(2) && on(6)) && !(on(0) && on(4) && on(6));
            // Components: ring neighbours are adjacent, and so are consecutive 4-neighbours.
            let mut parent: [usize; 8] = std::array::from_fn(|k| k);
            fn find(p: &mut [usize; 8], mut k: usize) -> usize {
                while p[k] != k {
                    k = p[k];
                }
                k
            }
            let links = (0..8)
                .map(|k| (k, (k + 1) % 8))
                .chain([(0, 2), (2, 4), (4, 6), (6, 0)]);
            for (i, j) in links {
                if on(i) && on(j) {
                    let (ri, rj) = (find(&mut parent, i), find(&mut parent, j));
                    parent[ri] = rj;
                }
            }
            t.comps[b] = (0..8)
                .filter(|&k| on(k) && find(&mut parent, k) == k)
                .count() as u8;
        }
        t
    })
}

/// Zhang–Suen thinning of `ink`, then removal of the staircase pixels it leaves on
/// diagonals. Returns the skeleton on the padded grid (width `w + 2`).
pub(super) fn thin(ink: &[bool], w: usize, h: usize) -> Vec<u8> {
    let pw = w + 2;
    let mut img = vec![0u8; pw * (h + 2)];
    let mut active = Vec::new();
    for y in 0..h {
        for x in 0..w {
            if ink[y * w + x] {
                let i = (y + 1) * pw + x + 1;
                img[i] = 1;
                active.push(i);
            }
        }
    }
    let r = ring(pw);
    let t = tables();
    loop {
        let mut changed = false;
        for zs in &t.zs {
            let del: Vec<usize> = active
                .iter()
                .copied()
                .filter(|&i| zs[bits(&img, i, &r) as usize])
                .collect();
            if !del.is_empty() {
                changed = true;
                for &i in &del {
                    img[i] = 0;
                }
                active.retain(|&i| img[i] != 0);
            }
        }
        if !changed {
            break;
        }
    }
    // A pixel whose neighbours form one connected group, that is not an end point and touches
    // the background on a 4-side is redundant: removing it keeps the line 8-connected.
    for &i in &active {
        let b = bits(&img, i, &r);
        if b.count_ones() >= 2 && t.comps[b as usize] == 1 && b & 0b0101_0101 != 0b0101_0101 {
            img[i] = 0;
        }
    }
    img
}

/// A node of the skeleton graph: an end point, an isolated pixel or a cluster of junction pixels.
pub(super) struct Node {
    pub px: Vec<usize>,
}

/// A chain of skeleton pixels from node `a` to node `b` (both included). Pure loops have
/// `a == b == NONE` and list their pixels once.
pub(super) struct Edge {
    pub a: usize,
    pub b: usize,
    pub px: Vec<usize>,
}

pub(super) struct Graph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
}

/// Builds the graph of a skeleton made by [`thin`] (padded grid of width `pw`).
pub(super) fn graph(img: &[u8], pw: usize) -> Graph {
    let r = ring(pw);
    let neighbours = |i: usize| {
        r.iter()
            .map(move |&o| i.wrapping_add_signed(o))
            .filter(|&j| img[j] != 0)
    };
    let deg = |i: usize| bits(img, i, &r).count_ones();
    let mut node_of = vec![NONE; img.len()];
    let mut nodes: Vec<Node> = Vec::new();
    let pix: Vec<usize> = (0..img.len()).filter(|&i| img[i] != 0).collect();
    for &i in &pix {
        let d = deg(i);
        if d == 2 || node_of[i] != NONE {
            continue;
        }
        let id = nodes.len();
        node_of[i] = id;
        let mut px = vec![i];
        if d >= 3 {
            let mut k = 0;
            while k < px.len() {
                let u = px[k];
                k += 1;
                for j in neighbours(u) {
                    if node_of[j] == NONE && deg(j) >= 3 {
                        node_of[j] = id;
                        px.push(j);
                    }
                }
            }
        }
        nodes.push(Node { px });
    }
    let mut seen = vec![false; img.len()];
    let mut direct = HashSet::new();
    let mut edges = Vec::new();
    for (n, node) in nodes.iter().enumerate() {
        for &u in &node.px {
            for q in neighbours(u) {
                let m = node_of[q];
                if m == n {
                    continue;
                }
                if m != NONE {
                    if direct.insert((n.min(m), n.max(m))) {
                        edges.push(Edge {
                            a: n,
                            b: m,
                            px: vec![u, q],
                        });
                    }
                    continue;
                }
                if seen[q] {
                    continue;
                }
                seen[q] = true;
                let mut px = vec![u, q];
                let (mut prev, mut cur) = (u, q);
                let end = loop {
                    let Some(j) = neighbours(cur).find(|&j| j != prev) else {
                        break NONE;
                    };
                    if node_of[j] != NONE {
                        px.push(j);
                        break node_of[j];
                    }
                    if seen[j] {
                        break NONE;
                    }
                    seen[j] = true;
                    px.push(j);
                    (prev, cur) = (cur, j);
                };
                if end != NONE {
                    edges.push(Edge { a: n, b: end, px });
                }
            }
        }
    }
    // What is left are rings of degree-2 pixels.
    for &i in &pix {
        if node_of[i] != NONE || seen[i] {
            continue;
        }
        seen[i] = true;
        let mut px = vec![i];
        let (mut prev, mut cur) = (NONE, i);
        while let Some(j) = neighbours(cur).find(|&j| j != prev && !seen[j]) {
            seen[j] = true;
            px.push(j);
            (prev, cur) = (cur, j);
        }
        edges.push(Edge {
            a: NONE,
            b: NONE,
            px,
        });
    }
    Graph { nodes, edges }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mask(rows: &[&str]) -> (Vec<bool>, usize, usize) {
        let w = rows[0].len();
        let m = rows
            .iter()
            .flat_map(|r| r.bytes().map(|b| b == b'#'))
            .collect();
        (m, w, rows.len())
    }

    #[test]
    fn distance_is_euclidean() {
        let (m, w, h) = mask(&["#######", "#######", "#######", "#######", "#######"]);
        let d = distance(&m, w, h);
        assert_eq!(d[0], 1.0);
        assert_eq!(d[2 * w + 3], 3.0);
        assert!((d[w + 1] - 2.0).abs() < 1e-6);
    }

    #[test]
    fn bar_thins_to_one_chain() {
        let (m, w, h) = mask(&[
            "..........",
            ".########.",
            ".########.",
            ".########.",
            "..........",
        ]);
        let img = thin(&m, w, h);
        let g = graph(&img, w + 2);
        assert_eq!(g.edges.len(), 1, "one chain");
        assert!(g.nodes.iter().all(|n| n.px.len() == 1));
    }
}
