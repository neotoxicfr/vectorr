//! Encapsulated PostScript, level 3 (gradients through `shfill`). Alpha is not representable.

use super::{fnum, norm_stops};
use crate::{Paint, Shape, Stop, VectorDoc};
use kurbo::{BezPath, PathEl, Point};
use std::fmt::Write;

fn p(v: f64) -> String {
    fnum(v, 3)
}

fn path(s: &mut String, bp: &BezPath) {
    let mut cur = Point::ZERO;
    s.push_str("newpath\n");
    for el in bp.elements() {
        match *el {
            PathEl::MoveTo(a) => {
                let _ = writeln!(s, "{} {} moveto", p(a.x), p(a.y));
                cur = a;
            }
            PathEl::LineTo(a) => {
                let _ = writeln!(s, "{} {} lineto", p(a.x), p(a.y));
                cur = a;
            }
            PathEl::QuadTo(q, a) => {
                let c1 = cur + (q - cur) * (2.0 / 3.0);
                let c2 = a + (q - a) * (2.0 / 3.0);
                let _ = writeln!(
                    s,
                    "{} {} {} {} {} {} curveto",
                    p(c1.x),
                    p(c1.y),
                    p(c2.x),
                    p(c2.y),
                    p(a.x),
                    p(a.y)
                );
                cur = a;
            }
            PathEl::CurveTo(a, b, d) => {
                let _ = writeln!(
                    s,
                    "{} {} {} {} {} {} curveto",
                    p(a.x),
                    p(a.y),
                    p(b.x),
                    p(b.y),
                    p(d.x),
                    p(d.y)
                );
                cur = d;
            }
            PathEl::ClosePath => s.push_str("closepath\n"),
        }
    }
}

fn rgb(c: [u8; 4]) -> String {
    format!(
        "{} {} {} setrgbcolor",
        fnum(c[0] as f64 / 255.0, 4),
        fnum(c[1] as f64 / 255.0, 4),
        fnum(c[2] as f64 / 255.0, 4)
    )
}

fn color(c: [f32; 3]) -> String {
    format!(
        "[{} {} {}]",
        fnum(c[0] as f64, 4),
        fnum(c[1] as f64, 4),
        fnum(c[2] as f64, 4)
    )
}

fn function(stops: &[Stop]) -> String {
    let st = norm_stops(stops);
    let seg = |a: &(f32, [f32; 3]), b: &(f32, [f32; 3])| {
        format!(
            "<< /FunctionType 2 /Domain [0 1] /C0 {} /C1 {} /N 1 >>",
            color(a.1),
            color(b.1)
        )
    };
    if st.len() == 2 {
        return seg(&st[0], &st[1]);
    }
    let subs: Vec<String> = st.windows(2).map(|w| seg(&w[0], &w[1])).collect();
    let bounds: Vec<String> = st[1..st.len() - 1]
        .iter()
        .map(|x| fnum(x.0 as f64, 5))
        .collect();
    let enc = "0 1 ".repeat(subs.len());
    format!(
        "<< /FunctionType 3 /Domain [0 1] /Functions [{}] /Bounds [{}] /Encode [{}] >>",
        subs.join(" "),
        bounds.join(" "),
        enc.trim_end()
    )
}

fn stroke(s: &mut String, sh: &Shape) {
    if let Some(k) = sh.stroke {
        let _ = writeln!(
            s,
            "{} {} setlinewidth 1 setlinecap 1 setlinejoin stroke",
            rgb(k.color),
            p(k.width as f64)
        );
    }
}

pub fn write(doc: &VectorDoc, scale: f64) -> Vec<u8> {
    let (w, h) = (doc.w as f64 * scale, doc.h as f64 * scale);
    let mut s = String::new();
    let _ = write!(
        s,
        "%!PS-Adobe-3.0 EPSF-3.0\n%%BoundingBox: 0 0 {} {}\n%%HiResBoundingBox: 0 0 {} {}\n\
         %%LanguageLevel: 3\n%%Pages: 1\n%%EndComments\n%%Page: 1 1\n",
        w.ceil() as i64,
        h.ceil() as i64,
        p(w),
        p(h)
    );
    // y down, source pixels as units.
    let _ = writeln!(s, "0 {} translate {} {} scale", p(h), p(scale), p(-scale));
    for sh in &doc.shapes {
        match &sh.fill {
            Some(Paint::Solid(c)) => {
                let _ = writeln!(s, "{}", rgb(*c));
                path(&mut s, &sh.path);
                if sh.stroke.is_some() {
                    s.push_str("gsave fill grestore\n");
                    stroke(&mut s, sh);
                } else {
                    s.push_str("fill\n");
                }
            }
            Some(g) => {
                let (stops, dict) = match g {
                    Paint::Linear { p0, p1, stops } => (
                        stops,
                        format!(
                            "/ShadingType 2 /Coords [{} {} {} {}]",
                            p(p0.x),
                            p(p0.y),
                            p(p1.x),
                            p(p1.y)
                        ),
                    ),
                    Paint::Radial { c, r, stops } => (
                        stops,
                        format!(
                            "/ShadingType 3 /Coords [{} {} 0 {} {} {}]",
                            p(c.x),
                            p(c.y),
                            p(c.x),
                            p(c.y),
                            p(*r)
                        ),
                    ),
                    Paint::Solid(_) => unreachable!(),
                };
                s.push_str("gsave\n");
                path(&mut s, &sh.path);
                let _ = writeln!(
                    s,
                    "clip\n<< {dict} /ColorSpace /DeviceRGB /Extend [true true] /Function {} >> shfill\ngrestore",
                    function(stops)
                );
                if sh.stroke.is_some() {
                    path(&mut s, &sh.path);
                    stroke(&mut s, sh);
                }
            }
            None => {
                if sh.stroke.is_some() {
                    path(&mut s, &sh.path);
                    stroke(&mut s, sh);
                }
            }
        }
    }
    s.push_str("%%Trailer\n%%EOF\n");
    s.into_bytes()
}
