//! Shapes recognised as simple figures: whole, partly hidden under another, or one figure
//! minus another.

use vectorr_core::{Control, Prim, Raster, Session, Settings, VectorDoc};

/// A figure: whether a point is inside, and its colour.
type Figure<'a> = (&'a dyn Fn(f64, f64) -> bool, [u8; 3]);

/// Renders figures in order, later ones on top, with 4×4 supersampled anti-aliasing, on a
/// white background.
fn render(w: u32, h: u32, figs: &[Figure]) -> Raster {
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0.0f64; 3];
            for sy in 0..4 {
                for sx in 0..4 {
                    let (fx, fy) = (
                        x as f64 + (sx as f64 + 0.5) / 4.0,
                        y as f64 + (sy as f64 + 0.5) / 4.0,
                    );
                    let mut c = [255u8; 3];
                    for (inside, col) in figs {
                        if inside(fx, fy) {
                            c = *col;
                        }
                    }
                    for k in 0..3 {
                        acc[k] += c[k] as f64 / 16.0;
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
