use kurbo::{BezPath, Circle, Rect, Shape as _};
use std::io::Cursor;
use vectorr_core::{
    ExportOptions, Format, Paint, Prim, Shape, Stop, Stroke, VectorDoc, export, export_split,
};

fn doc() -> VectorDoc {
    let rect = Rect::new(10.0, 10.0, 60.0, 40.0).to_path(0.1);
    // Ring: outer circle plus an opposite-wound hole.
    let mut ring = Circle::new((100.0, 60.0), 30.0).to_path(0.1);
    let mut hole = Circle::new((100.0, 60.0), 12.0).to_path(0.1);
    hole = BezPath::from_vec(hole.reverse_subpaths().elements().to_vec());
    ring.extend(hole);
    let grad = Rect::new(10.0, 70.0, 70.0, 110.0).to_path(0.1);
    let mut open = BezPath::new();
    open.move_to((80.0, 100.0));
    open.curve_to((90.0, 80.0), (110.0, 120.0), (130.0, 100.0));
    let mut d = VectorDoc {
        w: 140,
        h: 120,
        shapes: vec![
            Shape {
                path: rect,
                fill: Some(Paint::Solid([200, 30, 30, 255])),
                stroke: None,
                prim: None,
                cut: None,
            },
            Shape {
                path: ring,
                fill: Some(Paint::Solid([30, 90, 200, 128])),
                stroke: None,
                prim: None,
                cut: None,
            },
            Shape {
                path: grad,
                fill: Some(Paint::Linear {
                    p0: (10.0, 70.0).into(),
                    p1: (70.0, 110.0).into(),
                    stops: vec![
                        Stop {
                            offset: 0.0,
                            color: [255, 255, 0, 255],
                        },
                        Stop {
                            offset: 0.5,
                            color: [0, 200, 0, 255],
                        },
                        Stop {
                            offset: 1.0,
                            color: [0, 0, 0, 255],
                        },
                    ],
                }),
                stroke: None,
                prim: None,
                cut: None,
            },
            Shape {
                path: open,
                fill: None,
                stroke: Some(Stroke {
                    width: 3.0,
                    color: [10, 10, 10, 255],
                }),
                prim: None,
                cut: None,
            },
        ],
        palette: vec![[200, 30, 30, 255]],
        ..Default::default()
    };
    d.refresh_stats();
    d
}

fn opts(scale: f64) -> ExportOptions {
    ExportOptions {
        scale,
        ..Default::default()
    }
}

fn text(f: Format) -> String {
    String::from_utf8(export(&doc(), f, &opts(1.0)).unwrap()).unwrap()
}

#[test]
fn svg_parses_and_scales() {
    let bytes = export(&doc(), Format::Svg, &opts(2.0)).unwrap();
    let tree = resvg::usvg::Tree::from_data(&bytes, &resvg::usvg::Options::default()).unwrap();
    assert_eq!((tree.size().width(), tree.size().height()), (280.0, 240.0));
    let compact = export(&doc(), Format::SvgCompact, &opts(1.0)).unwrap();
    assert!(resvg::usvg::Tree::from_data(&compact, &resvg::usvg::Options::default()).is_ok());
    assert!(compact.len() < export(&doc(), Format::Svg, &opts(1.0)).unwrap().len());
}

#[test]
fn pdf_has_one_page_with_exact_media_box() {
    for f in [Format::Pdf, Format::Ai] {
        let bytes = export(&doc(), f, &opts(1.5)).unwrap();
        let pdf = lopdf::Document::load_mem(&bytes).unwrap();
        let pages = pdf.get_pages();
        assert_eq!(pages.len(), 1);
        let page = pdf.get_dictionary(*pages.values().next().unwrap()).unwrap();
        let mb: Vec<f32> = page
            .get(b"MediaBox")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o.as_float().unwrap())
            .collect();
        assert_eq!(mb, vec![0.0, 0.0, 210.0, 180.0]);
        // Gradient + alpha resources and a decodable content stream.
        let content = pdf.get_page_content(*pages.values().next().unwrap());
        let c = String::from_utf8_lossy(&content);
        assert!(
            c.contains("W\n") && c.contains("n\n/Sh0 sh") && c.contains("/GS0 gs"),
            "{c}"
        );
        let raw = String::from_utf8_lossy(&bytes);
        assert!(raw.contains("/ShadingType 2") && raw.contains("/FunctionType 3"));
    }
}

#[test]
fn eps_structure() {
    let s = text(Format::Eps);
    assert!(s.starts_with("%!PS-Adobe-3.0 EPSF-3.0\n"));
    assert!(s.contains("%%BoundingBox: 0 0 140 120"));
    assert!(s.contains("%%HiResBoundingBox: 0 0 140 120"));
    assert!(s.contains("shfill") && s.contains("fill\n") && s.contains("curveto"));
    assert!(s.trim_end().ends_with("%%EOF"));
}

#[test]
fn dxf_layers_and_entities() {
    let s = text(Format::Dxf);
    assert!(s.starts_with("0\nSECTION\n"));
    assert!(s.trim_end().ends_with("0\nEOF"));
    let d = dxf::Drawing::load(&mut Cursor::new(s.as_bytes())).unwrap();
    let layers: Vec<String> = d
        .layers()
        .map(|l| l.name.clone())
        .filter(|n| n.starts_with("C_"))
        .collect();
    assert_eq!(layers.len(), 4, "{layers:?}");
    assert!(layers.contains(&"C_c81e1e".to_string()));
    let polylines = d
        .entities()
        .filter(|e| matches!(e.specific, dxf::entities::EntityType::Polyline(_)))
        .count();
    // rect + ring (2 loops) + gradient rect + open curve
    assert_eq!(polylines, 5);
    // Y axis flipped, millimetres: the rect's top-left (10, 10) is at y = (120 - 10) px.
    assert!(s.contains(&format!("{}\n", 10.0 * 0.264_583_3)[..5]));

    let l = text(Format::DxfLines);
    let d = dxf::Drawing::load(&mut Cursor::new(l.as_bytes())).unwrap();
    let lines = d
        .entities()
        .filter(|e| matches!(e.specific, dxf::entities::EntityType::Line(_)))
        .count();
    assert!(lines > 20);
    assert!(
        !d.entities()
            .any(|e| matches!(e.specific, dxf::entities::EntityType::Polyline(_)))
    );
}

#[test]
fn emf_records_are_consistent() {
    let b = export(&doc(), Format::Emf, &opts(1.0)).unwrap();
    let u = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    assert_eq!(u(0), 1);
    assert_eq!(u(40), 0x464D_4520);
    assert_eq!(u(48) as usize, b.len());
    let mut off = 0;
    let (mut n, mut last) = (0, 0);
    while off < b.len() {
        let size = u(off + 4) as usize;
        assert!(size >= 8 && size.is_multiple_of(4) && off + size <= b.len());
        last = u(off);
        off += size;
        n += 1;
    }
    assert_eq!(off, b.len());
    assert_eq!(n, u(52));
    assert_eq!(last, 14, "ends with EMR_EOF");
}

#[test]
fn plotter_formats() {
    let h = text(Format::Hpgl);
    assert!(h.starts_with("IN;\n"));
    assert!(h.contains("SP1;") && h.contains("SP4;") && h.contains("PD") && h.contains("PU"));
    // y up: the rect's top edge (y = 10 px of 120) is near the top of the plot.
    assert!(h.contains(&format!(
        "{}",
        (110.0f64 * 0.264_583_3 * 40.0).round() as i64
    )));

    let g = text(Format::Gcode);
    assert!(g.starts_with("G21 G90\n"));
    assert!(g.contains("M3 S1000") && g.contains("M5") && g.contains("G0 X") && g.contains("G1 X"));
    assert!(g.contains("F1000") && g.contains("F3000"));
}

#[test]
fn images_have_the_right_size() {
    for (f, alpha) in [
        (Format::Png, true),
        (Format::Jpg, false),
        (Format::Webp, true),
        (Format::Tiff, true),
        (Format::Bmp, true),
    ] {
        let b = export(&doc(), f, &opts(2.0)).unwrap();
        let im = image::load_from_memory(&b).unwrap();
        assert_eq!((im.width(), im.height()), (280, 240), "{f:?}");
        let px = im.to_rgba8();
        // Corner is outside every shape: transparent, or white for JPEG.
        let c = px.get_pixel(0, 239);
        if alpha {
            assert_eq!(c[3], 0, "{f:?}");
        } else {
            assert!(c[0] > 240 && c[1] > 240 && c[2] > 240);
        }
        // Inside the red rectangle.
        let r = px.get_pixel(60, 60);
        assert!(r[0] > 150 && r[1] < 90, "{f:?} {r:?}");
    }
    let o = ExportOptions {
        background: Some([0, 0, 255, 255]),
        ..Default::default()
    };
    let b = export(&doc(), Format::Png, &o).unwrap();
    let im = image::load_from_memory(&b).unwrap().to_rgba8();
    assert_eq!(im.get_pixel(0, 119).0, [0, 0, 255, 255]);
}

#[test]
fn split_gives_one_file_per_colour() {
    let parts = export_split(&doc(), Format::Svg, &opts(1.0)).unwrap();
    let names: Vec<&str> = parts.iter().map(|p| p.0.as_str()).collect();
    assert_eq!(names.len(), 4);
    assert!(names.contains(&"couleur-c81e1e"));
    assert!(names.contains(&"couleur-1e5ac8"));
    assert!(names.contains(&"couleur-0a0a0a"));
    for (_, b) in &parts {
        let t = resvg::usvg::Tree::from_data(b, &resvg::usvg::Options::default()).unwrap();
        assert_eq!(t.size().width(), 140.0);
    }
    let red = &parts.iter().find(|p| p.0 == "couleur-c81e1e").unwrap().1;
    assert_eq!(String::from_utf8_lossy(red).matches("<path").count(), 1);
}

#[test]
fn bad_scale_is_an_error() {
    assert!(export(&doc(), Format::Pdf, &opts(0.0)).is_err());
    assert!(export(&doc(), Format::Png, &opts(f64::NAN)).is_err());
    // Huge scales: refused before flattening (DXF, G-code) or allocating (raster).
    assert!(export(&doc(), Format::Dxf, &opts(1e12)).is_err());
    assert!(export(&doc(), Format::Png, &opts(1e12)).is_err());
    let mut big = doc();
    (big.w, big.h) = (20000, 20000);
    assert!(export(&big, Format::Png, &opts(2.0)).is_err());
    // Cutting options out of range: no "Xinf" or negative feed written.
    let mut o = opts(1.0);
    o.gcode.mm_per_px = 1e308;
    assert!(export(&doc(), Format::Gcode, &o).is_err());
    let mut o = opts(1.0);
    o.gcode.feed = -5.0;
    assert!(export(&doc(), Format::Gcode, &o).is_err());
    assert!(export(&doc(), Format::Gcode, &opts(1.0)).is_ok());
}

/// Shapes that are exactly a circle or an ellipse are written natively where the format can.
#[test]
fn primitives_are_written_natively() {
    let circle = |c: (f64, f64), r: f64| Shape {
        path: Circle::new(c, r).to_path(0.01),
        fill: Some(Paint::Solid([200, 30, 30, 255])),
        stroke: None,
        cut: None,
        prim: Some(Prim::Circle { c: c.into(), r }),
    };
    let ellipse = Shape {
        path: kurbo::Ellipse::new((150.0, 50.0), (40.0, 20.0), 0.5).to_path(0.01),
        fill: Some(Paint::Solid([30, 30, 200, 255])),
        stroke: None,
        cut: None,
        prim: Some(Prim::Ellipse {
            c: (150.0, 50.0).into(),
            rx: 40.0,
            ry: 20.0,
            rot: 0.5,
        }),
    };
    let rect = Shape {
        path: Rect::new(10.0, 70.0, 40.0, 90.0).to_path(0.1),
        fill: Some(Paint::Solid([30, 200, 30, 255])),
        stroke: None,
        cut: None,
        prim: Some(Prim::Rect {
            c: (25.0, 80.0).into(),
            w: 30.0,
            h: 20.0,
            rot: 0.0,
            r: 4.0,
        }),
    };
    let d = VectorDoc {
        w: 200,
        h: 100,
        shapes: vec![circle((50.0, 50.0), 25.0), ellipse, rect],
        palette: vec![[200, 30, 30, 255], [30, 30, 200, 255]],
        ..Default::default()
    };
    let svg = String::from_utf8(export(&d, Format::Svg, &opts(1.0)).unwrap()).unwrap();
    assert!(
        svg.contains(r##"<circle fill="#c81e1e" cx="50" cy="50" r="25"/>"##),
        "{svg}"
    );
    assert!(
        svg.contains(r#"rx="40" ry="20" transform="rotate(28.648 150 50)""#),
        "{svg}"
    );
    assert!(
        svg.contains(r#"x="10" y="70" width="30" height="20" rx="4"/>"#),
        "{svg}"
    );
    let dxf = String::from_utf8(export(&d, Format::Dxf, &opts(1.0)).unwrap()).unwrap();
    assert_eq!(dxf.matches("\nCIRCLE\n").count(), 1);
    let lines = String::from_utf8(export(&d, Format::DxfLines, &opts(1.0)).unwrap()).unwrap();
    assert!(!lines.contains("CIRCLE"));
    let g = String::from_utf8(export(&d, Format::Gcode, &opts(1.0)).unwrap()).unwrap();
    let arc: Vec<&str> = g.lines().filter(|l| l.starts_with("G2 ")).collect();
    assert_eq!(arc.len(), 1, "{g}");
    // Starts at the rightmost point (75, 50) px, centre 25 px to the left: I = -25 px in mm.
    let i_mm = -25.0 * 0.264_583_3;
    assert!(
        arc[0].contains(&format!("I{}", (i_mm * 1e4f64).round() / 1e4)),
        "{}",
        arc[0]
    );
    // A crescent (circle minus a circle) is no circle for the cutting formats.
    let mut crescent = circle((50.0, 50.0), 25.0);
    let mut p = crescent.path.clone();
    p.extend(Circle::new((60.0, 50.0), 20.0).to_path(0.01));
    crescent.path = p;
    crescent.cut = Some(Prim::Circle {
        c: (60.0, 50.0).into(),
        r: 20.0,
    });
    let d = VectorDoc {
        shapes: vec![crescent],
        ..d
    };
    let dxf = String::from_utf8(export(&d, Format::Dxf, &opts(1.0)).unwrap()).unwrap();
    assert!(!dxf.contains("\nCIRCLE\n"));
    let g = String::from_utf8(export(&d, Format::Gcode, &opts(1.0)).unwrap()).unwrap();
    assert!(!g.lines().any(|l| l.starts_with("G2 ")), "{g}");
}

#[test]
fn format_metadata() {
    assert_eq!(Format::Hpgl.extension(), "plt");
    assert!(Format::Eps.is_vector() && !Format::Png.is_vector());
    assert_eq!(Format::Svg.mime(), "image/svg+xml");
}
