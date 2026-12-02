//! Enhanced Metafile: path records with solid brushes and pens. Gradients become their average
//! colour and alpha is dropped (EMF has neither without GDI+ extensions).

use super::{MM_PER_PX, shape_color};
use crate::{Paint, VectorDoc};
use kurbo::{PathEl, Point};

/// Logical units per output pixel (fixed point, EMF coordinates are integers).
const FIX: f64 = 16.0;

struct Emf {
    buf: Vec<u8>,
    records: u32,
}

impl Emf {
    fn rec(&mut self, kind: u32, body: &[u8]) {
        debug_assert!(body.len().is_multiple_of(4));
        self.buf.extend_from_slice(&kind.to_le_bytes());
        self.buf
            .extend_from_slice(&((body.len() + 8) as u32).to_le_bytes());
        self.buf.extend_from_slice(body);
        self.records += 1;
    }

    fn u32s(&mut self, kind: u32, vals: &[u32]) {
        let body: Vec<u8> = vals.iter().flat_map(|v| v.to_le_bytes()).collect();
        self.rec(kind, &body);
    }
}

fn colorref(c: [u8; 4]) -> u32 {
    c[0] as u32 | (c[1] as u32) << 8 | (c[2] as u32) << 16
}

pub fn write(doc: &VectorDoc, scale: f64) -> Vec<u8> {
    let (wp, hp) = (
        (doc.w as f64 * scale).max(1.0),
        (doc.h as f64 * scale).max(1.0),
    );
    let (wpx, hpx) = (wp.ceil() as i32, hp.ceil() as i32);
    let fix = FIX * scale;
    let pt = |p: Point| ((p.x * fix).round() as i32, (p.y * fix).round() as i32);

    let mut e = Emf {
        buf: Vec::new(),
        records: 0,
    };
    // Header is patched at the end.
    e.rec(1, &[0; 92]);
    e.u32s(17, &[8]); // SETMAPMODE: MM_ANISOTROPIC
    e.u32s(9, &[(wp * FIX).round() as u32, (hp * FIX).round() as u32]); // SETWINDOWEXTEX
    e.u32s(11, &[wpx as u32, hpx as u32]); // SETVIEWPORTEXTEX
    e.u32s(19, &[2]); // SETPOLYFILLMODE: WINDING
    e.u32s(18, &[1]); // SETBKMODE: TRANSPARENT
    const NULL_BRUSH: u32 = 0x8000_0005;
    const NULL_PEN: u32 = 0x8000_0008;

    for sh in &doc.shapes {
        let fill = sh.fill.as_ref().map(Paint::average);
        let Some(_) = shape_color(sh) else { continue };
        match fill {
            Some(c) => {
                e.u32s(39, &[1, 0, colorref(c), 0]); // CREATEBRUSHINDIRECT: solid
                e.u32s(37, &[1]);
            }
            None => e.u32s(37, &[NULL_BRUSH]),
        }
        match sh.stroke {
            Some(k) => {
                let w = (k.width as f64 * fix).round().max(1.0) as u32;
                e.u32s(38, &[2, 0, w, 0, colorref(k.color)]); // CREATEPEN: solid
                e.u32s(37, &[2]);
            }
            None => e.u32s(37, &[NULL_PEN]),
        }
        e.rec(59, &[]); // BEGINPATH
        let mut cur = Point::ZERO;
        let mut lines: Vec<(i32, i32)> = Vec::new();
        let mut curves: Vec<(i32, i32)> = Vec::new();
        // POLYLINETO (6) and POLYBEZIERTO (5): 32-bit points (88/89 are the 16-bit forms).
        let flush = |e: &mut Emf, lines: &mut Vec<(i32, i32)>, curves: &mut Vec<(i32, i32)>| {
            for (kind, v) in [(6u32, &mut *lines), (5u32, &mut *curves)] {
                if v.is_empty() {
                    continue;
                }
                let mut body = Vec::with_capacity(20 + v.len() * 8);
                body.extend_from_slice(&[0u8; 16]); // bounds (ignored by players)
                body.extend_from_slice(&(v.len() as u32).to_le_bytes());
                for (x, y) in v.drain(..) {
                    body.extend_from_slice(&x.to_le_bytes());
                    body.extend_from_slice(&y.to_le_bytes());
                }
                e.rec(kind, &body);
            }
        };
        for el in sh.path.elements() {
            match *el {
                PathEl::MoveTo(a) => {
                    flush(&mut e, &mut lines, &mut curves);
                    let (x, y) = pt(a);
                    e.u32s(27, &[x as u32, y as u32]);
                    cur = a;
                }
                PathEl::LineTo(a) => {
                    if !curves.is_empty() {
                        flush(&mut e, &mut lines, &mut curves);
                    }
                    lines.push(pt(a));
                    cur = a;
                }
                PathEl::QuadTo(q, a) => {
                    if !lines.is_empty() {
                        flush(&mut e, &mut lines, &mut curves);
                    }
                    let c1 = cur + (q - cur) * (2.0 / 3.0);
                    let c2 = a + (q - a) * (2.0 / 3.0);
                    curves.extend([pt(c1), pt(c2), pt(a)]);
                    cur = a;
                }
                PathEl::CurveTo(a, b, d) => {
                    if !lines.is_empty() {
                        flush(&mut e, &mut lines, &mut curves);
                    }
                    curves.extend([pt(a), pt(b), pt(d)]);
                    cur = d;
                }
                PathEl::ClosePath => {
                    flush(&mut e, &mut lines, &mut curves);
                    e.rec(61, &[]); // CLOSEFIGURE
                }
            }
        }
        flush(&mut e, &mut lines, &mut curves);
        e.rec(60, &[]); // ENDPATH
        let bounds = [0u32; 4];
        let kind = match (fill.is_some(), sh.stroke.is_some()) {
            (true, true) => 63, // STROKEANDFILLPATH
            (true, false) => 62,
            (false, _) => 64,
        };
        e.u32s(kind, &bounds);
        e.u32s(37, &[NULL_BRUSH]); // deselect before deleting
        e.u32s(37, &[NULL_PEN]);
        if fill.is_some() {
            e.u32s(40, &[1]); // DELETEOBJECT
        }
        if sh.stroke.is_some() {
            e.u32s(40, &[2]);
        }
    }
    e.u32s(14, &[0, 16, 20]); // EOF

    // Patch the header (100 bytes: base 88 + extension 1).
    let total = e.buf.len() as u32;
    let records = e.records;
    let frame = [
        0,
        0,
        (wp * MM_PER_PX * 100.0).round() as i32,
        (hp * MM_PER_PX * 100.0).round() as i32,
    ];
    let mut h = Vec::with_capacity(92);
    for v in [0, 0, wpx - 1, hpx - 1] {
        h.extend_from_slice(&v.to_le_bytes());
    }
    for v in frame {
        h.extend_from_slice(&v.to_le_bytes());
    }
    h.extend_from_slice(&0x464D_4520u32.to_le_bytes()); // " EMF"
    h.extend_from_slice(&0x0001_0000u32.to_le_bytes());
    h.extend_from_slice(&total.to_le_bytes());
    h.extend_from_slice(&records.to_le_bytes());
    h.extend_from_slice(&4u16.to_le_bytes()); // handles (0 unused, 1, 2, + 1)
    h.extend_from_slice(&0u16.to_le_bytes());
    h.extend_from_slice(&[0u8; 12]); // description, palette: none
    for v in [wpx, hpx] {
        h.extend_from_slice(&v.to_le_bytes()); // reference device, pixels
    }
    for v in [
        (wp * MM_PER_PX).round() as i32,
        (hp * MM_PER_PX).round() as i32,
    ] {
        h.extend_from_slice(&v.max(1).to_le_bytes()); // reference device, millimetres
    }
    h.extend_from_slice(&[0u8; 12]); // pixel format, OpenGL
    debug_assert_eq!(h.len(), 92);
    e.buf[8..100].copy_from_slice(&h);
    e.buf
}
