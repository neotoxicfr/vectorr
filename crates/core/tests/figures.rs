//! Shapes recognised as simple figures: whole, partly hidden under another, or one figure
//! minus another.

use vectorr_core::{Control, Prim, Raster, Session, Settings, VectorDoc};

/// A figure: whether a point is inside, and its colour.
type Figure<'a> = (&'a dyn Fn(f64, f64) -> bool, [u8; 3]);

/// Renders figures in order, later ones on top, with 4×4 supersampled anti-aliasing, on a
/// white background.
fn render(w: u32, h: u32, figs: &[Figure]) -> Raster {
    render_ss(w, h, figs, 4)
}

/// [`render`] with `ss`×`ss` samples per pixel (finer coverage for nearly straight edges,
/// which 4×4 quantises to quarter pixels).
fn render_ss(w: u32, h: u32, figs: &[Figure], ss: u32) -> Raster {
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0.0f64; 3];
            for sy in 0..ss {
                for sx in 0..ss {
                    let (fx, fy) = (
                        x as f64 + (sx as f64 + 0.5) / ss as f64,
                        y as f64 + (sy as f64 + 0.5) / ss as f64,
                    );
                    let mut c = [255u8; 3];
                    for (inside, col) in figs {
                        if inside(fx, fy) {
                            c = *col;
                        }
                    }
                    for k in 0..3 {
                        acc[k] += c[k] as f64 / (ss * ss) as f64;
                    }
                }
            }
            px.extend(acc.map(|v| v.round() as u8));
            px.push(255);
        }
    }
    Raster::from_rgba8(w, h, &px)
}

fn run(r: Raster) -> VectorDoc {
    Session::new(r)
        .run(&Settings::default(), &Control::default())
        .expect("vectorised")
}

fn disc(cx: f64, cy: f64, r: f64) -> impl Fn(f64, f64) -> bool {
    move |x, y| (x - cx).hypot(y - cy) < r
}

#[test]
fn circle_hidden_under_a_square_is_completed_below_it() {
    let circle = disc(80.0, 80.0, 50.0);
    let square = |x: f64, y: f64| (100.0..170.0).contains(&x) && (90.0..160.0).contains(&y);
    let doc = run(render(
        200,
        180,
        &[(&circle, [220, 40, 50]), (&square, [30, 80, 170])],
    ));
    let ci = doc
        .shapes
        .iter()
        .position(|s| matches!(s.prim, Some(Prim::Circle { .. })))
        .expect("red circle recognised");
    let Some(Prim::Circle { c, r }) = doc.shapes[ci].prim else {
        unreachable!()
    };
    assert!(
        c.distance((80.0, 80.0).into()) < 0.3 && (r - 50.0).abs() < 0.3,
        "{c:?} {r}"
    );
    let sq = doc
        .shapes
        .iter()
        .position(|s| matches!(s.prim, Some(Prim::Rect { .. })) && s.key_color().unwrap()[0] < 100)
        .expect("blue square recognised");
    assert!(ci < sq, "the circle must be drawn below the square");
}

#[test]
fn crescent_is_a_circle_minus_a_circle() {
    let big = disc(100.0, 90.0, 60.0);
    let bite = disc(130.0, 75.0, 50.0);
    let crescent = |x: f64, y: f64| big(x, y) && !bite(x, y);
    let doc = run(render(200, 180, &[(&crescent, [40, 40, 40])]));
    let s = doc
        .shapes
        .iter()
        .find(|s| s.cut.is_some())
        .expect("crescent recognised as a difference");
    match (s.prim, s.cut) {
        (Some(Prim::Circle { c, r }), Some(Prim::Circle { c: k, r: q })) => {
            assert!(
                c.distance((100.0, 90.0).into()) < 0.5 && (r - 60.0).abs() < 0.5,
                "{c:?} {r}"
            );
            assert!(
                k.distance((130.0, 75.0).into()) < 0.5 && (q - 50.0).abs() < 0.5,
                "{k:?} {q}"
            );
        }
        other => panic!("{other:?}"),
    }
    let svg = String::from_utf8(
        vectorr_core::export(&doc, vectorr_core::Format::Svg, &Default::default()).unwrap(),
    )
    .unwrap();
    assert!(
        svg.contains("<mask id=") && svg.contains(r#"mask="url(#m"#),
        "{svg}"
    );
}

#[test]
fn notched_rectangle_is_a_rectangle_minus_a_circle() {
    let rect = |x: f64, y: f64| (30.0..170.0).contains(&x) && (40.0..140.0).contains(&y);
    let notch = disc(170.0, 90.0, 30.0);
    let shape = |x: f64, y: f64| rect(x, y) && !notch(x, y);
    let doc = run(render(200, 180, &[(&shape, [20, 120, 60])]));
    let s = doc
        .shapes
        .iter()
        .find(|s| s.cut.is_some())
        .expect("notched rectangle recognised as a difference");
    assert!(matches!(s.prim, Some(Prim::Rect { .. })), "{:?}", s.prim);
    assert!(matches!(s.cut, Some(Prim::Circle { .. })), "{:?}", s.cut);
}

#[test]
fn wave_of_constant_width_is_one_stroke() {
    // A sine wave drawn with a 4 px round pen.
    let wave: Vec<(f64, f64)> = (0..=400)
        .map(|k| {
            let x = 20.0 + k as f64 * 0.4;
            (x, 60.0 + 25.0 * (x / 25.0).sin())
        })
        .collect();
    let pen = |x: f64, y: f64| {
        wave.windows(2).any(|s| {
            let ((ax, ay), (bx, by)) = (s[0], s[1]);
            let (dx, dy) = (bx - ax, by - ay);
            let t = (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
            (x - ax - dx * t).hypot(y - ay - dy * t) < 2.0
        })
    };
    let doc = run(render(220, 120, &[(&pen, [30, 30, 30])]));
    let st = doc
        .shapes
        .iter()
        .find_map(|s| s.stroke)
        .expect("wave recognised as a stroke");
    assert!((st.width - 4.0).abs() < 0.3, "{}", st.width);
    assert_eq!(doc.shapes.len(), 2, "background and the stroke only");
}

#[test]
fn geometric_clean_up_squares_a_slightly_turned_figure() {
    // An L turned by 1.2° about (100, 90).
    let (s, c) = 1.2f64.to_radians().sin_cos();
    let el = move |x: f64, y: f64| {
        let (u, v) = (x - 100.0, y - 90.0);
        let (x, y) = (100.0 + u * c + v * s, 90.0 - u * s + v * c);
        let arm =
            |x0: f64, x1: f64, y0: f64, y1: f64| (x0..x1).contains(&x) && (y0..y1).contains(&y);
        arm(50.0, 80.0, 30.0, 150.0) || arm(50.0, 150.0, 120.0, 150.0)
    };
    let settings = Settings {
        geometric: true,
        ..Settings::default()
    };
    let doc = Session::new(render_ss(200, 180, &[(&el, [40, 60, 140])], 16))
        .run(&settings, &Control::default())
        .expect("vectorised");
    let shape = doc
        .shapes
        .iter()
        .find(|s| s.key_color().is_some_and(|k| k[2] > 100 && k[0] < 100))
        .expect("the L");
    let mut long = 0;
    for seg in shape.path.segments() {
        if let kurbo::PathSeg::Line(l) = seg {
            let d = l.p1 - l.p0;
            if d.hypot() > 20.0 {
                long += 1;
                assert!(
                    d.x.abs() < 1e-6 || d.y.abs() < 1e-6,
                    "{l:?} {:?}",
                    shape.path
                );
            }
        }
    }
    assert_eq!(long, 6, "{:?}", shape.path);
}
