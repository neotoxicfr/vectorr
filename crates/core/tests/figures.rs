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

/// A straight edge at a sub-pixel position gives a whole line of one blend colour: it must
/// not read as pixel art (blend lines kept as shapes) nor shift the figure.
#[test]
fn rectangle_with_sub_pixel_edges_keeps_its_size() {
    let (x0, y0, x1, y1) = (20.3, 30.6, 90.2, 80.5);
    let rect = move |x: f64, y: f64| (x0..x1).contains(&x) && (y0..y1).contains(&y);
    let all = |_: f64, _: f64| true;
    let doc = run(render_ss(
        120,
        120,
        &[(&all, [255, 255, 255]), (&rect, [30, 30, 30])],
        16,
    ));
    assert_eq!(doc.shapes.len(), 2, "background and rectangle only");
    let Some(Prim::Rect { c, w, h, .. }) = doc.shapes.iter().find_map(|s| {
        (s.key_color() == Some([30, 30, 30, 255]))
            .then_some(s.prim)
            .flatten()
    }) else {
        panic!("rectangle not recognised");
    };
    assert!(
        c.distance(((x0 + x1) / 2.0, (y0 + y1) / 2.0).into()) < 0.1
            && (w - (x1 - x0)).abs() < 0.1
            && (h - (y1 - y0)).abs() < 0.1,
        "{c:?} {w} {h}"
    );
}

/// The anti-aliased rim of a saturated figure (a gamma sRGB mix, curved in OKLab) is not a
/// colour of its own.
#[test]
fn saturated_circle_rim_is_a_blend() {
    for (dx, dy) in [(0.0, 0.0), (0.5, 0.25)] {
        let (cx, cy) = (60.0 + dx, 60.0 + dy);
        let d = disc(cx, cy, 40.0);
        let all = |_: f64, _: f64| true;
        let doc = run(render_ss(
            120,
            120,
            &[(&all, [20, 40, 120]), (&d, [230, 200, 40])],
            16,
        ));
        let Some(Prim::Circle { c, r }) = doc
            .shapes
            .iter()
            .find_map(|s| s.prim.filter(|p| matches!(p, Prim::Circle { .. })))
        else {
            panic!("circle not recognised at offset ({dx}, {dy})");
        };
        assert!(
            c.distance((cx, cy).into()) < 0.05 && (r - 40.0).abs() < 0.05,
            "{c:?} {r}"
        );
    }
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

/// Distance a cubic travels backwards along its chord.
fn backtrack(c: &kurbo::CubicBez) -> f64 {
    use kurbo::ParamCurve;
    let ch = c.p3 - c.p0;
    let len = ch.hypot();
    if len < 1e-9 {
        return 0.0;
    }
    let (mut back, mut last) = (0.0, 0.0);
    for k in 1..=32 {
        let x = (c.eval(k as f64 / 32.0) - c.p0).dot(ch) / len;
        back += (last - x).max(0.0);
        last = x;
    }
    back
}

#[test]
fn no_fitted_curve_doubles_back_on_the_corpus() {
    // On nearly straight samples a fitted cubic may overshoot and come back along the line:
    // invisible in a fill, followed by an outline or a cutter.
    use resvg::{tiny_skia, usvg};
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/gen");
    let mut checked = 0;
    for e in std::fs::read_dir(&dir).expect("corpus") {
        let path = e.expect("entry").path();
        if path.extension().is_none_or(|x| x != "svg") {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("svg");
        let tree = usvg::Tree::from_str(&text, &usvg::Options::default()).expect("parsed");
        let (w, h) = (tree.size().width() as u32, tree.size().height() as u32);
        let mut pm = tiny_skia::Pixmap::new(w, h).expect("pixmap");
        resvg::render(&tree, tiny_skia::Transform::identity(), &mut pm.as_mut());
        let px: Vec<u8> = pm
            .pixels()
            .iter()
            .flat_map(|p| {
                let c = p.demultiply();
                [c.red(), c.green(), c.blue(), c.alpha()]
            })
            .collect();
        let doc = run(Raster::from_rgba8(w, h, &px));
        for s in &doc.shapes {
            for seg in s.path.segments() {
                if let kurbo::PathSeg::Cubic(c) = seg {
                    assert!(backtrack(&c) <= 0.1, "{}: {c:?}", path.display());
                }
            }
        }
        checked += 1;
    }
    assert!(checked >= 10, "{checked} images");
}

/// A flat area whose colour cluster is cut along a gradient (snow caps among mountains under a
/// sky ramp) keeps its own colour: the palette adds such peaks after splitting.
#[test]
fn flat_peak_beside_a_gradient_keeps_its_colour() {
    use resvg::{tiny_skia, usvg};
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/gen/landscape.svg");
    let text = std::fs::read_to_string(&path).expect("svg");
    let tree = usvg::Tree::from_str(&text, &usvg::Options::default()).expect("parsed");
    let (w, h) = (tree.size().width() as u32, tree.size().height() as u32);
    let mut pm = tiny_skia::Pixmap::new(w, h).expect("pixmap");
    resvg::render(&tree, tiny_skia::Transform::identity(), &mut pm.as_mut());
    let px: Vec<u8> = pm
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    let src = Raster::from_rgba8(w, h, &px);
    let doc = run(src.clone());
    // The mountains share their colour with a band of the sky: they used to melt into it.
    let wrong =
        vectorr_core::metrics::wrong_area(&src, &vectorr_core::render::render_raster(&doc, None));
    assert!(wrong < 1.5, "{wrong:.2} % of the image wrongly coloured");
    let snow = [0xf2u8, 0xd7, 0xe6];
    assert!(
        doc.palette
            .iter()
            .any(|c| (0..3).all(|k| (c[k] as i32 - snow[k] as i32).abs() <= 6)),
        "{:?}",
        doc.palette
    );
}
