//! DXF R12 (ASCII): one layer per colour, closed polylines or plain LINE entities.

use super::{MM_PER_PX, Poly, flatten, fnum, shape_color};
use crate::doc::Prim;
use std::fmt::Write;

/// AutoCAD Colour Index palette (index 1..=255).
fn aci_palette() -> Vec<(u8, [u8; 3])> {
    let mut v = vec![
        (1, [255, 0, 0]),
        (2, [255, 255, 0]),
        (3, [0, 255, 0]),
        (4, [0, 255, 255]),
        (5, [0, 0, 255]),
        (6, [255, 0, 255]),
        (7, [255, 255, 255]),
        (8, [65, 65, 65]),
        (9, [128, 128, 128]),
    ];
    let values = [1.0f32, 0.65, 0.5, 0.3, 0.15];
    let mut idx = 10u8;
    for g in 0..24 {
        let hue = g as f32 * 15.0;
        for &val in &values {
            for sat in [1.0f32, 0.5] {
                v.push((idx, hsv(hue, sat, val)));
                idx += 1;
            }
        }
    }
    for (i, g) in [51u8, 91, 132, 173, 214, 255].into_iter().enumerate() {
        v.push((250 + i as u8, [g, g, g]));
    }
    v
}

fn hsv(h: f32, s: f32, v: f32) -> [u8; 3] {
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r, g, b].map(|t| ((t + m) * 255.0).floor() as u8)
}

fn nearest_aci(pal: &[(u8, [u8; 3])], c: [u8; 3]) -> u8 {
    pal.iter()
        .min_by_key(|(_, p)| {
            (0..3)
                .map(|i| (p[i] as i32 - c[i] as i32).pow(2))
                .sum::<i32>()
        })
        .map_or(7, |e| e.0)
}

fn tag(s: &mut String, code: i32, val: impl std::fmt::Display) {
    let _ = write!(s, "{code}\n{val}\n");
}

pub fn write(doc: &crate::VectorDoc, scale: f64, lines: bool) -> Vec<u8> {
    let k = MM_PER_PX * scale;
    // Flatten to 0.1 output pixel.
    let tol = 0.1 / scale;
    let pal = aci_palette();
    let h = doc.h as f64;
    let pt = |p: kurbo::Point| (fnum(p.x * k, 4), fnum((h - p.y) * k, 4));

    // Layers in order of first use.
    let mut layers: Vec<[u8; 3]> = Vec::new();
    let mut items: Vec<(usize, Vec<Poly>, Option<Prim>)> = Vec::new();
    for sh in &doc.shapes {
        let Some(c) = shape_color(sh) else { continue };
        let key = [c[0], c[1], c[2]];
        let li = layers.iter().position(|l| *l == key).unwrap_or_else(|| {
            layers.push(key);
            layers.len() - 1
        });
        // A circle minus a figure (crescent) is not a circle: written from its path.
        items.push((
            li,
            flatten(&sh.path, tol),
            sh.prim.filter(|_| sh.cut.is_none()),
        ));
    }
    let name = |c: [u8; 3]| format!("C_{:02x}{:02x}{:02x}", c[0], c[1], c[2]);
    let true_color = |c: [u8; 3]| ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | c[2] as u32;

    let mut s = String::new();
    tag(&mut s, 0, "SECTION");
    tag(&mut s, 2, "HEADER");
    tag(&mut s, 9, "$ACADVER");
    tag(&mut s, 1, "AC1009");
    tag(&mut s, 9, "$INSUNITS");
    tag(&mut s, 70, 4);
    tag(&mut s, 0, "ENDSEC");
    tag(&mut s, 0, "SECTION");
    tag(&mut s, 2, "TABLES");
    tag(&mut s, 0, "TABLE");
    tag(&mut s, 2, "LAYER");
    tag(&mut s, 70, layers.len());
    for &c in &layers {
        tag(&mut s, 0, "LAYER");
        tag(&mut s, 2, name(c));
        tag(&mut s, 70, 0);
        tag(&mut s, 62, nearest_aci(&pal, c));
        tag(&mut s, 420, true_color(c));
        tag(&mut s, 6, "CONTINUOUS");
    }
    tag(&mut s, 0, "ENDTAB");
    tag(&mut s, 0, "ENDSEC");
    tag(&mut s, 0, "SECTION");
    tag(&mut s, 2, "ENTITIES");
    for (li, polys, prim) in &items {
        let c = layers[*li];
        let (layer, aci, tc) = (name(c), nearest_aci(&pal, c), true_color(c));
        // R12 has CIRCLE (not ELLIPSE); the lines-only variant stays made of LINEs.
        if !lines && let Some(Prim::Circle { c, r }) = prim {
            let (x, y) = pt(*c);
            tag(&mut s, 0, "CIRCLE");
            tag(&mut s, 8, &layer);
            tag(&mut s, 62, aci);
            tag(&mut s, 420, tc);
            tag(&mut s, 10, x);
            tag(&mut s, 20, y);
            tag(&mut s, 30, 0);
            tag(&mut s, 40, fnum(r * k, 4));
            continue;
        }
        for poly in polys {
            if lines {
                let n = poly.pts.len();
                let segs = if poly.closed { n } else { n - 1 };
                for i in 0..segs {
                    let (x1, y1) = pt(poly.pts[i]);
                    let (x2, y2) = pt(poly.pts[(i + 1) % n]);
                    tag(&mut s, 0, "LINE");
                    tag(&mut s, 8, &layer);
                    tag(&mut s, 62, aci);
                    tag(&mut s, 420, tc);
                    tag(&mut s, 10, x1);
                    tag(&mut s, 20, y1);
                    tag(&mut s, 30, 0);
                    tag(&mut s, 11, x2);
                    tag(&mut s, 21, y2);
                    tag(&mut s, 31, 0);
                }
            } else {
                tag(&mut s, 0, "POLYLINE");
                tag(&mut s, 8, &layer);
                tag(&mut s, 62, aci);
                tag(&mut s, 420, tc);
                tag(&mut s, 66, 1);
                tag(&mut s, 70, i32::from(poly.closed));
                for &q in &poly.pts {
                    let (x, y) = pt(q);
                    tag(&mut s, 0, "VERTEX");
                    tag(&mut s, 8, &layer);
                    tag(&mut s, 10, x);
                    tag(&mut s, 20, y);
                    tag(&mut s, 30, 0);
                }
                tag(&mut s, 0, "SEQEND");
                tag(&mut s, 8, &layer);
            }
        }
    }
    tag(&mut s, 0, "ENDSEC");
    tag(&mut s, 0, "EOF");
    s.into_bytes()
}
