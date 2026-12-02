//! SVG writer: readable or compact (relative commands, minimal precision).

use crate::doc::{Paint, Prim, VectorDoc};
use kurbo::PathEl;
use std::fmt::Write;

fn hex(c: [u8; 4]) -> String {
    let h = format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]);
    // #aabbcc -> #abc when possible
    let b = h.as_bytes();
    if b[1] == b[2] && b[3] == b[4] && b[5] == b[6] {
        format!("#{}{}{}", b[1] as char, b[3] as char, b[5] as char)
    } else {
        h
    }
}

fn num(v: f64, prec: usize) -> String {
    let mut s = format!("{v:.prec$}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if s == "-0" {
        s = "0".into();
    }
    if let Some(r) = s.strip_prefix("0.") {
        s = format!(".{r}");
    } else if let Some(r) = s.strip_prefix("-0.") {
        s = format!("-.{r}");
    }
    s
}

/// Appends coordinates, adding a separator only when needed.
fn push_nums(out: &mut String, vals: &[f64], prec: usize) {
    for v in vals {
        let s = num(*v, prec);
        let need_sep = !(out.ends_with(|c: char| c.is_ascii_alphabetic())
            || s.starts_with('-')
            || (s.starts_with('.')
                && out
                    .rsplit(|c: char| !(c.is_ascii_digit() || c == '.'))
                    .next()
                    .is_some_and(|t| t.contains('.'))));
        if need_sep {
            out.push(' ');
        }
        out.push_str(&s);
    }
}

/// Path data with relative commands.
pub fn path_data(p: &kurbo::BezPath, prec: usize) -> String {
    let mut d = String::new();
    let (mut cx, mut cy) = (0.0, 0.0);
    let (mut sx, mut sy) = (0.0, 0.0);
    let q = |v: f64| -> f64 {
        let m = 10f64.powi(prec as i32);
        (v * m).round() / m
    };
    for el in p.elements() {
        match *el {
            PathEl::MoveTo(a) => {
                let (x, y) = (q(a.x), q(a.y));
                d.push('m');
                push_nums(&mut d, &[x - cx, y - cy], prec);
                (cx, cy, sx, sy) = (x, y, x, y);
            }
            PathEl::LineTo(a) => {
                let (x, y) = (q(a.x), q(a.y));
                if x == cx {
                    d.push('v');
                    push_nums(&mut d, &[y - cy], prec);
                } else if y == cy {
                    d.push('h');
                    push_nums(&mut d, &[x - cx], prec);
                } else {
                    d.push('l');
                    push_nums(&mut d, &[x - cx, y - cy], prec);
                }
                (cx, cy) = (x, y);
            }
            PathEl::QuadTo(a, b) => {
                let (ax, ay, x, y) = (q(a.x), q(a.y), q(b.x), q(b.y));
                d.push('q');
                push_nums(&mut d, &[ax - cx, ay - cy, x - cx, y - cy], prec);
                (cx, cy) = (x, y);
            }
            PathEl::CurveTo(a, b, c) => {
                let (ax, ay, bx, by, x, y) = (q(a.x), q(a.y), q(b.x), q(b.y), q(c.x), q(c.y));
                d.push('c');
                push_nums(
                    &mut d,
                    &[ax - cx, ay - cy, bx - cx, by - cy, x - cx, y - cy],
                    prec,
                );
                (cx, cy) = (x, y);
            }
            PathEl::ClosePath => {
                d.push('z');
                (cx, cy) = (sx, sy);
            }
        }
    }
    d
}

/// Writes the document as SVG. `compact` drops whitespace and lowers precision.
/// A figure as an SVG element with the given attributes.
fn prim_elem(p: &Prim, attrs: &str, prec: usize) -> String {
    let rotate = |deg: f64, c: kurbo::Point| {
        if deg.abs() < 1e-3 {
            String::new()
        } else {
            format!(
                r#" transform="rotate({} {} {})""#,
                num(deg, 3),
                num(c.x, prec),
                num(c.y, prec)
            )
        }
    };
    match *p {
        Prim::Circle { c, r } => format!(
            r#"<circle {attrs} cx="{}" cy="{}" r="{}"/>"#,
            num(c.x, prec),
            num(c.y, prec),
            num(r, prec)
        ),
        Prim::Ellipse { c, rx, ry, rot } => format!(
            r#"<ellipse {attrs} cx="{}" cy="{}" rx="{}" ry="{}"{}/>"#,
            num(c.x, prec),
            num(c.y, prec),
            num(rx, prec),
            num(ry, prec),
            rotate(rot.to_degrees(), c)
        ),
        Prim::Rect { c, w, h, rot, r } => format!(
            r#"<rect {attrs} x="{}" y="{}" width="{}" height="{}"{}{}/>"#,
            num(c.x - w / 2.0, prec),
            num(c.y - h / 2.0, prec),
            num(w, prec),
            num(h, prec),
            if r > 0.0 {
                format!(r#" rx="{}""#, num(r, prec))
            } else {
                String::new()
            },
            rotate(rot.to_degrees(), c)
        ),
    }
}

pub fn write(doc: &VectorDoc, compact: bool) -> String {
    write_with(doc, compact, false)
}

/// Compact SVG whose paths carry their layer colour (`data-c="#rrggbb"`), for the preview.
pub fn write_keyed(doc: &VectorDoc) -> String {
    write_with(doc, true, true)
}

fn write_with(doc: &VectorDoc, compact: bool, keyed: bool) -> String {
    let prec = if compact { 2 } else { 3 };
    let nl = if compact { "" } else { "\n" };
    let mut s = String::new();
    let _ = write!(
        s,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">{nl}"#,
        w = doc.w,
        h = doc.h
    );
    let mut defs = String::new();
    for (i, sh) in doc.shapes.iter().enumerate() {
        let fill = match &sh.fill {
            None => "none".to_string(),
            Some(Paint::Solid(c)) => hex(*c),
            Some(Paint::Linear { p0, p1, stops }) => {
                let _ = write!(
                    defs,
                    r#"<linearGradient id="g{i}" gradientUnits="userSpaceOnUse" x1="{}" y1="{}" x2="{}" y2="{}">"#,
                    num(p0.x, prec),
                    num(p0.y, prec),
                    num(p1.x, prec),
                    num(p1.y, prec)
                );
                for st in stops {
                    let _ = write!(
                        defs,
                        r#"<stop offset="{}" stop-color="{}"{}/>"#,
                        num(st.offset as f64, 3),
                        hex(st.color),
                        if st.color[3] < 255 {
                            format!(r#" stop-opacity="{}""#, num(st.color[3] as f64 / 255.0, 3))
                        } else {
                            String::new()
                        }
                    );
                }
                defs.push_str("</linearGradient>");
                format!("url(#g{i})")
            }
            Some(Paint::Radial { c, r, stops }) => {
                let _ = write!(
                    defs,
                    r#"<radialGradient id="g{i}" gradientUnits="userSpaceOnUse" cx="{}" cy="{}" r="{}">"#,
                    num(c.x, prec),
                    num(c.y, prec),
                    num(*r, prec)
                );
                for st in stops {
                    let _ = write!(
                        defs,
                        r#"<stop offset="{}" stop-color="{}"{}/>"#,
                        num(st.offset as f64, 3),
                        hex(st.color),
                        if st.color[3] < 255 {
                            format!(r#" stop-opacity="{}""#, num(st.color[3] as f64 / 255.0, 3))
                        } else {
                            String::new()
                        }
                    );
                }
                defs.push_str("</radialGradient>");
                format!("url(#g{i})")
            }
        };
        let mut attrs = format!(r#"fill="{fill}""#);
        if keyed && let Some(c) = sh.key_color() {
            let _ = write!(
                attrs,
                r##" data-c="#{:02x}{:02x}{:02x}""##,
                c[0], c[1], c[2]
            );
        }
        if let Some(Paint::Solid(c)) = &sh.fill
            && c[3] < 255
        {
            let _ = write!(attrs, r#" fill-opacity="{}""#, num(c[3] as f64 / 255.0, 3));
        }
        if let Some(st) = &sh.stroke {
            let _ = write!(
                attrs,
                r#" stroke="{}" stroke-width="{}" stroke-linecap="round" stroke-linejoin="round""#,
                hex(st.color),
                num(st.width as f64, prec)
            );
        }
        // The mask goes on a group around the figure: on a figure with a `transform`, it would
        // be read in the turned frame.
        let mut masked = false;
        if let (Some(_), Some(cut)) = (&sh.prim, &sh.cut) {
            let _ = write!(
                defs,
                r##"<mask id="m{i}" maskUnits="userSpaceOnUse" x="0" y="0" width="{w}" height="{h}"><rect width="{w}" height="{h}" fill="#fff"/>{}</mask>"##,
                prim_elem(cut, r##"fill="#000""##, prec),
                w = doc.w,
                h = doc.h
            );
            masked = true;
        }
        match &sh.prim {
            Some(p) if masked => {
                let _ = write!(
                    s,
                    r#"<g mask="url(#m{i})">{}</g>{nl}"#,
                    prim_elem(p, &attrs, prec)
                );
            }
            Some(p) => {
                let _ = write!(s, "{}{nl}", prim_elem(p, &attrs, prec));
            }
            None => {
                let _ = write!(
                    s,
                    r#"<path {attrs} d="{}"/>{nl}"#,
                    path_data(&sh.path, prec)
                );
            }
        }
    }
    if !defs.is_empty() {
        s.insert_str(
            s.find('>').map_or(0, |i| i + 1),
            &format!("{nl}<defs>{defs}</defs>"),
        );
    }
    s.push_str("</svg>");
    s.push_str(nl);
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::Shape;

    #[test]
    fn numbers_are_minimal() {
        assert_eq!(num(0.5, 2), ".5");
        assert_eq!(num(-0.25, 2), "-.25");
        assert_eq!(num(3.0, 2), "3");
        assert_eq!(num(-0.0001, 2), "0");
    }

    #[test]
    fn mask_of_a_turned_figure_is_on_a_group() {
        // On the turned rectangle itself, the mask would be read in the turned frame and
        // cut the circle in the wrong place.
        let doc = VectorDoc {
            w: 100,
            h: 100,
            shapes: vec![Shape {
                fill: Some(Paint::Solid([0, 0, 0, 255])),
                prim: Some(Prim::Rect {
                    c: (50.0, 50.0).into(),
                    w: 60.0,
                    h: 20.0,
                    rot: 0.5,
                    r: 0.0,
                }),
                cut: Some(Prim::Circle {
                    c: (70.0, 60.0).into(),
                    r: 10.0,
                }),
                ..Shape::default()
            }],
            ..VectorDoc::default()
        };
        let svg = write(&doc, true);
        assert!(svg.contains(r#"<g mask="url(#m0)"><rect"#), "{svg}");
        assert!(
            !svg.contains(r#"transform="rotate(28.65 50 50)" mask"#),
            "{svg}"
        );
    }

    #[test]
    fn relative_path() {
        let mut p = kurbo::BezPath::new();
        p.move_to((1.0, 1.0));
        p.line_to((4.0, 1.0));
        p.line_to((4.0, 3.5));
        p.close_path();
        assert_eq!(path_data(&p, 2), "m1 1h3v2.5z");
    }
}
