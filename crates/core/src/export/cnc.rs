//! Plotter / cutter outputs: HPGL (vinyl cutters) and G-code (laser, CNC).

use super::{GcodeOptions, Poly, flatten, fnum, shape_color};
use crate::VectorDoc;
use kurbo::Point;
use std::fmt::Write;

/// Outlines in output units (y up), one list per colour, in order of first use.
fn outlines(doc: &VectorDoc, unit: f64, scale: f64) -> Vec<([u8; 3], Vec<Vec<Point>>)> {
    let h = doc.h as f64;
    let tol = 0.1 / scale;
    let mut out: Vec<([u8; 3], Vec<Vec<Point>>)> = Vec::new();
    for sh in &doc.shapes {
        let Some(c) = shape_color(sh) else { continue };
        let key = [c[0], c[1], c[2]];
        let i = out.iter().position(|o| o.0 == key).unwrap_or_else(|| {
            out.push((key, Vec::new()));
            out.len() - 1
        });
        for Poly { mut pts, closed } in flatten(&sh.path, tol) {
            if closed {
                pts.push(pts[0]);
            }
            out[i].1.push(
                pts.iter()
                    .map(|p| Point::new(p.x * unit, (h - p.y) * unit))
                    .collect(),
            );
        }
    }
    out
}

pub fn hpgl(doc: &VectorDoc, scale: f64, mm_per_px: f64) -> Vec<u8> {
    const PER_MM: f64 = 40.0;
    let unit = mm_per_px * scale * PER_MM;
    let mut s = String::from("IN;\n");
    for (pen, (_, contours)) in outlines(doc, unit, scale).iter().enumerate() {
        let _ = writeln!(s, "SP{};", pen + 1);
        for c in contours {
            let _ = writeln!(s, "PU{},{};", c[0].x.round() as i64, c[0].y.round() as i64);
            let pts: Vec<String> = c[1..]
                .iter()
                .map(|p| format!("{},{}", p.x.round() as i64, p.y.round() as i64))
                .collect();
            let _ = writeln!(s, "PD{};", pts.join(","));
        }
        s.push_str("PU;\n");
    }
    s.push_str("SP0;\n");
    s.into_bytes()
}

/// Orders contours greedily: next one is the closest start (open ones may be reversed).
fn order(contours: Vec<Vec<Point>>) -> Vec<Vec<Point>> {
    let mut rest = contours;
    let mut out = Vec::with_capacity(rest.len());
    let mut at = Point::ZERO;
    while !rest.is_empty() {
        let mut best = (f64::MAX, 0usize, false);
        for (i, c) in rest.iter().enumerate() {
            let d0 = at.distance_squared(c[0]);
            if d0 < best.0 {
                best = (d0, i, false);
            }
            let open = c.first() != c.last();
            if open {
                let d1 = at.distance_squared(c[c.len() - 1]);
                if d1 < best.0 {
                    best = (d1, i, true);
                }
            }
        }
        let mut c = rest.swap_remove(best.1);
        if best.2 {
            c.reverse();
        }
        at = c[c.len() - 1];
        out.push(c);
    }
    out
}

pub fn gcode(doc: &VectorDoc, scale: f64, o: &GcodeOptions) -> Vec<u8> {
    let unit = o.mm_per_px * scale;
    let all: Vec<Vec<Point>> = outlines(doc, unit, scale)
        .into_iter()
        .flat_map(|(_, c)| c)
        .collect();
    let mut s = String::new();
    let _ = writeln!(s, "G21 G90\nM5");
    for c in order(all) {
        let xy = |p: Point| format!("X{} Y{}", fnum(p.x, 3), fnum(p.y, 3));
        let _ = writeln!(s, "G0 {} F{}", xy(c[0]), fnum(o.travel_feed, 1));
        let _ = writeln!(s, "M3 S{}", o.power);
        for (i, p) in c[1..].iter().enumerate() {
            if i == 0 {
                let _ = writeln!(s, "G1 {} F{}", xy(*p), fnum(o.feed, 1));
            } else {
                let _ = writeln!(s, "G1 {}", xy(*p));
            }
        }
        s.push_str("M5\n");
    }
    s.push_str("G0 X0 Y0\nM2\n");
    s.into_bytes()
}
