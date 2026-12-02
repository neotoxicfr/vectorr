//! PDF (also used for `.ai`): one page of w×h points × scale, paths, strokes, alpha, gradients.

use super::norm_stops;
use crate::{Paint, Shape, Stop, VectorDoc};
use kurbo::{BezPath, PathEl};
use pdf_writer::{
    Content, Finish, Name, Pdf, Rect, Ref,
    types::{LineCapStyle, LineJoinStyle},
};

fn path(c: &mut Content, p: &BezPath) {
    let mut cur = kurbo::Point::ZERO;
    for el in p.elements() {
        match *el {
            PathEl::MoveTo(a) => {
                c.move_to(a.x as f32, a.y as f32);
                cur = a;
            }
            PathEl::LineTo(a) => {
                c.line_to(a.x as f32, a.y as f32);
                cur = a;
            }
            PathEl::QuadTo(q, a) => {
                let c1 = cur + (q - cur) * (2.0 / 3.0);
                let c2 = a + (q - a) * (2.0 / 3.0);
                c.cubic_to(
                    c1.x as f32,
                    c1.y as f32,
                    c2.x as f32,
                    c2.y as f32,
                    a.x as f32,
                    a.y as f32,
                );
                cur = a;
            }
            PathEl::CurveTo(a, b, d) => {
                c.cubic_to(
                    a.x as f32, a.y as f32, b.x as f32, b.y as f32, d.x as f32, d.y as f32,
                );
                cur = d;
            }
            PathEl::ClosePath => {
                c.close_path();
            }
        }
    }
}

/// Writes the colour function of a gradient (type 2, or type 3 over several stops).
fn function(pdf: &mut Pdf, id: Ref, next: &mut i32, stops: &[Stop]) {
    let st = norm_stops(stops);
    if st.len() == 2 {
        let mut f = pdf.exponential_function(id);
        f.domain([0.0, 1.0]).c0(st[0].1).c1(st[1].1).n(1.0);
        return;
    }
    let mut subs = Vec::new();
    for w in st.windows(2) {
        let sid = Ref::new(*next);
        *next += 1;
        pdf.exponential_function(sid)
            .domain([0.0, 1.0])
            .c0(w[0].1)
            .c1(w[1].1)
            .n(1.0);
        subs.push(sid);
    }
    let bounds: Vec<f32> = st[1..st.len() - 1].iter().map(|s| s.0).collect();
    let mut f = pdf.stitching_function(id);
    f.domain([0.0, 1.0])
        .functions(subs.iter().copied())
        .bounds(bounds)
        .encode((0..subs.len()).flat_map(|_| [0.0, 1.0]));
}

pub fn write(doc: &VectorDoc, scale: f64) -> Vec<u8> {
    let s = scale as f32;
    let (pw, ph) = (doc.w as f32 * s, doc.h as f32 * s);
    let (catalog, tree, page, content_id) = (Ref::new(1), Ref::new(2), Ref::new(3), Ref::new(4));
    let mut next = 5;
    let mut pdf = Pdf::new();
    let mut c = Content::new();
    // y down, source pixels as units.
    c.transform([s, 0.0, 0.0, -s, 0.0, ph]);
    let mut shadings: Vec<(String, Ref)> = Vec::new();
    let mut alphas: Vec<(u8, String, Ref)> = Vec::new();

    for sh in &doc.shapes {
        draw_shape(&mut pdf, &mut c, sh, &mut next, &mut shadings, &mut alphas);
    }

    pdf.catalog(catalog).pages(tree);
    pdf.pages(tree).kids([page]).count(1);
    {
        let mut p = pdf.page(page);
        p.media_box(Rect::new(0.0, 0.0, pw, ph))
            .parent(tree)
            .contents(content_id);
        let mut res = p.resources();
        if !shadings.is_empty() {
            let mut d = res.shadings();
            for (n, r) in &shadings {
                d.pair(Name(n.as_bytes()), *r);
            }
            d.finish();
        }
        if !alphas.is_empty() {
            let mut d = res.ext_g_states();
            for (_, n, r) in &alphas {
                d.pair(Name(n.as_bytes()), *r);
            }
            d.finish();
        }
    }
    pdf.stream(content_id, &c.finish());
    pdf.finish()
}

fn draw_shape(
    pdf: &mut Pdf,
    c: &mut Content,
    sh: &Shape,
    next: &mut i32,
    shadings: &mut Vec<(String, Ref)>,
    alphas: &mut Vec<(u8, String, Ref)>,
) {
    let mut gs = |pdf: &mut Pdf, a: u8, next: &mut i32| -> String {
        if let Some(e) = alphas.iter().find(|e| e.0 == a) {
            return e.1.clone();
        }
        let id = Ref::new(*next);
        *next += 1;
        let af = a as f32 / 255.0;
        pdf.ext_graphics(id)
            .non_stroking_alpha(af)
            .stroking_alpha(af);
        let name = format!("GS{}", alphas.len());
        alphas.push((a, name.clone(), id));
        name
    };
    let rgb = |c: [u8; 4]| {
        [
            c[0] as f32 / 255.0,
            c[1] as f32 / 255.0,
            c[2] as f32 / 255.0,
        ]
    };

    match &sh.fill {
        Some(Paint::Solid(col)) => {
            c.save_state();
            if col[3] < 255 {
                let n = gs(pdf, col[3], next);
                c.set_parameters(Name(n.as_bytes()));
            }
            let [r, g, b] = rgb(*col);
            c.set_fill_rgb(r, g, b);
            path(c, &sh.path);
            if let Some(k) = sh.stroke {
                let [r, g, b] = rgb(k.color);
                c.set_stroke_rgb(r, g, b)
                    .set_line_width(k.width)
                    .set_line_cap(LineCapStyle::RoundCap)
                    .set_line_join(LineJoinStyle::RoundJoin)
                    .fill_nonzero_and_stroke();
            } else {
                c.fill_nonzero();
            }
            c.restore_state();
        }
        Some(grad) => {
            let (stops, coords, kind) = match grad {
                Paint::Linear { p0, p1, stops } => (
                    stops,
                    vec![p0.x as f32, p0.y as f32, p1.x as f32, p1.y as f32],
                    2,
                ),
                Paint::Radial { c: ctr, r, stops } => (
                    stops,
                    vec![
                        ctr.x as f32,
                        ctr.y as f32,
                        0.0,
                        ctr.x as f32,
                        ctr.y as f32,
                        *r as f32,
                    ],
                    3,
                ),
                Paint::Solid(_) => unreachable!(),
            };
            let fid = Ref::new(*next);
            *next += 1;
            function(pdf, fid, next, stops);
            let sid = Ref::new(*next);
            *next += 1;
            {
                let mut d = pdf.indirect(sid).dict();
                d.pair(Name(b"ShadingType"), kind);
                d.pair(Name(b"ColorSpace"), Name(b"DeviceRGB"));
                d.insert(Name(b"Coords")).array().items(coords);
                d.pair(Name(b"Function"), fid);
                d.insert(Name(b"Extend")).array().items([true, true]);
            }
            let name = format!("Sh{}", shadings.len());
            c.save_state();
            path(c, &sh.path);
            c.clip_nonzero().end_path();
            c.shading(Name(name.as_bytes()));
            c.restore_state();
            shadings.push((name, sid));
            stroke_only(c, sh, &rgb);
        }
        None => stroke_only(c, sh, &rgb),
    }
}

fn stroke_only(c: &mut Content, sh: &Shape, rgb: &impl Fn([u8; 4]) -> [f32; 3]) {
    // A stroke on a gradient shape, or a stroke-only shape.
    if matches!(sh.fill, Some(Paint::Solid(_))) {
        return;
    }
    if let Some(k) = sh.stroke {
        let [r, g, b] = rgb(k.color);
        c.save_state();
        c.set_stroke_rgb(r, g, b)
            .set_line_width(k.width)
            .set_line_cap(LineCapStyle::RoundCap)
            .set_line_join(LineJoinStyle::RoundJoin);
        path(c, &sh.path);
        c.stroke();
        c.restore_state();
    }
}
