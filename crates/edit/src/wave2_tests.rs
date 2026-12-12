//! Shapes, image opacity and clips, the stacking order, content bounds, tiled watermarks and
//! Bates numbers, in the content they write.

use std::sync::Arc;

use pdfcraft_cos::{Document, Object};

use crate::*;

/// One 300 × 300 page drawing `content`; /Im0 is a picture and /Fm0 a form that fills
/// [0 0 50 50], /GS0 half opaque.
fn pdf(content: &str) -> Document {
    let mut objs = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /XObject << /Im0 6 0 R /Fm0 7 0 R >> /ExtGState << /GS0 << /ca 0.5 >> >> >> >>".to_string(),
    ];
    objs.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()));
    objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into());
    objs.push(
        "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 1 >>\nstream\n@\nendstream".into(),
    );
    objs.push("<< /Type /XObject /Subtype /Form /BBox [0 0 50 50] /Length 19 >>\nstream\n0 0 90 90 re 0 g f \nendstream".into());
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    Document::open(Arc::new(out)).unwrap()
}

fn reopen(doc: &Document) -> Document {
    let bytes = pdfcraft_cos::write_full(doc, &pdfcraft_cos::SaveOptions::default()).unwrap();
    Document::open(Arc::new(bytes)).unwrap()
}

fn content(doc: &Document) -> String {
    let p = pdfcraft_model::page(doc, 0).unwrap();
    let streams = crate::text::content_streams(doc, &p.dict).unwrap();
    streams.into_iter().map(|s| String::from_utf8_lossy(&s.data).into_owned()).collect::<Vec<_>>().join("\n")
}

fn shape(kind: ShapeKind) -> PageShape {
    PageShape { kind, fill: ShapeFill::Solid([0.0, 0.0, 1.0]), ..Default::default() }
}

fn target(kind: ObjectKind, index: usize) -> ObjectTarget {
    ObjectTarget { kind, index }
}

/// Every object's kind and box, by what it is.
fn boxes(doc: &Document) -> Vec<(ObjectKind, [i64; 4])> {
    editable_objects(doc, 0).unwrap().iter().map(|o| (o.target.kind, o.rect.map(|v| v.round() as i64))).collect()
}

/// The order in which the page paints: each thing's box.
fn order(doc: &Document) -> Vec<[i64; 4]> {
    crate::text::page_paint(doc, 0).unwrap().painted.iter().map(|p| p.rect.map(|v| v.round() as i64)).collect()
}

#[test]
fn every_kind_of_shape_reads_back_as_it_was_written() {
    let points = vec![[10.0, 10.0], [60.0, 80.0], [120.0, 20.0]];
    let kinds = [
        ShapeKind::Line { start: [10.0, 10.0], end: [110.0, 10.0] },
        ShapeKind::Rectangle { rect: [10.0, 20.0, 110.0, 80.0] },
        ShapeKind::RoundedRectangle { rect: [10.0, 20.0, 110.0, 80.0], radius: 12.0 },
        ShapeKind::Ellipse { rect: [10.0, 20.0, 110.0, 80.0] },
        ShapeKind::Polyline { points: points.clone() },
        ShapeKind::Polygon { points: points.clone() },
        ShapeKind::Bezier { start: [10.0, 10.0], segments: vec![([20.0, 90.0], [80.0, 90.0], [90.0, 10.0])], closed: true },
        ShapeKind::Freehand { points },
    ];
    for kind in kinds {
        let mut doc = pdf("");
        let mut s = shape(kind);
        s.dash = vec![4.0, 2.0];
        (s.line_cap, s.line_join, s.opacity, s.rotation) = (1, 2, 0.5, 30.0);
        add_content(&mut doc, 0, &Content::Shape(s.clone())).unwrap();
        let mut doc = reopen(&doc);
        assert_eq!(added_on(&doc, 0)[0].content, Content::Shape(s.clone()));
        move_objects(&mut doc, 0, &[target(ObjectKind::Added, 0)], [5.0, 7.0]).unwrap();
        let Content::Shape(moved) = &added_on(&doc, 0)[0].content else { panic!() };
        let (a, b) = (s.translated(5.0, 7.0).bounds(), moved.bounds());
        assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3), "{a:?} {b:?}");
    }
}

#[test]
fn gradients_are_real_shadings_and_leave_nothing_behind() {
    let stops = |n: usize| (0..n).map(|i| GradientStop { offset: i as f64 / (n - 1) as f64, color: [i as f64 / n as f64; 3] }).collect::<Vec<_>>();
    let mut doc = pdf("");
    let mut s = shape(ShapeKind::Rectangle { rect: [10.0, 10.0, 110.0, 60.0] });
    s.fill = ShapeFill::LinearGradient { start: [10.0, 10.0], end: [110.0, 10.0], stops: stops(3) };
    add_content(&mut doc, 0, &Content::Shape(s.clone())).unwrap();
    let shadings = |doc: &Document| -> Vec<i64> {
        let p = pdfcraft_model::page(doc, 0).unwrap();
        let res = doc.resolve(p.dict.get(b"Resources").unwrap());
        let Some(all) = res.as_dict().and_then(|r| r.get(b"Shading")).map(|s| doc.resolve(s)) else { return Vec::new() };
        all.as_dict().unwrap().iter().filter_map(|(_, s)| doc.resolve(s).as_dict().and_then(|d| d.int(b"ShadingType"))).collect()
    };
    assert_eq!(shadings(&doc), [2]);
    assert!(content(&doc).contains(" sh"));
    s.fill = ShapeFill::RadialGradient { center: [60.0, 35.0], radius: 50.0, stops: stops(2) };
    for _ in 0..3 {
        update_content(&mut doc, 0, 0, &Content::Shape(s.clone())).unwrap();
        assert_eq!(shadings(&doc), [3], "one, however often it is changed");
    }
    delete_content(&mut doc, 0, 0).unwrap();
    assert!(shadings(&reopen(&doc)).is_empty());
}

#[test]
fn an_opacity_is_set_for_the_picture_alone_and_replaced_by_the_next() {
    let mut doc = pdf("q 100 0 0 100 10 10 cm /GS0 gs /Im0 Do Q /Im0 Do");
    for opacity in [0.3, 0.7] {
        change_image(&mut doc, 0, 0, &ImageChange::SetOpacity(opacity)).unwrap();
        let read: Vec<f64> = crate::page_images(&reopen(&doc), 0).unwrap().iter().map(|i| i.opacity).collect();
        assert_eq!(read, [opacity, 1.0], "read back, and the other picture stays opaque");
    }
    let drawn = content(&doc);
    assert_eq!(drawn.matches("/PdfCraftImageOpacity MP").count(), 1, "{drawn}");
    assert!(drawn.find("/GS0 gs").unwrap() < drawn.find("/PCGS70 gs").unwrap(), "after the page's own: {drawn}");
    assert!(drawn.find("/PCGS70 gs").unwrap() < drawn.find("/Im0 Do").unwrap());
}

#[test]
fn an_object_goes_between_two_things_of_one_state() {
    // Everything in one scaled, clipped `q … Q`, after state set at the page's own level.
    let mut doc = pdf("0 0 1 rg 3 w q 0 0 250 250 re W n 2 0 0 2 0 0 cm 0 1 0 rg 10 10 40 40 re f 15 15 40 40 re f Q 200 200 50 50 re f");
    add_content(&mut doc, 0, &Content::Shape(PageShape { stroke_color: None, ..shape(ShapeKind::Rectangle { rect: [35.0, 35.0, 60.0, 60.0] }) }))
        .unwrap();
    let before = order(&doc);
    assert_eq!(before, [[20, 20, 100, 100], [30, 30, 110, 110], [200, 200, 250, 250], [35, 35, 60, 60]]);
    let added = target(ObjectKind::Added, 0);
    arrange_object(&mut doc, 0, added, ArrangeOrder::SendBackward).unwrap();
    let mut doc = reopen(&doc);
    assert_eq!(order(&doc), [[20, 20, 100, 100], [35, 35, 60, 60], [30, 30, 110, 110], [200, 200, 250, 250]]);
    assert_eq!(boxes(&doc).iter().filter(|b| b.0 == ObjectKind::Added).count(), 1);
    // The colours after the cut are those before it.
    let drawn = content(&doc);
    let cut = drawn.rfind("15 15 40 40 re").unwrap();
    assert!(drawn[..cut].contains("0 1 0 rg") && drawn[..cut].contains("2 0 0 2 0 0 cm"), "{drawn}");
    arrange_object(&mut doc, 0, added, ArrangeOrder::SendBackward).unwrap();
    assert_eq!(order(&doc)[0], [35, 35, 60, 60]);
    assert!(arrange_object(&mut doc, 0, added, ArrangeOrder::SendBackward).is_err());
    assert!(arrange_object(&mut doc, 0, added, ArrangeOrder::SendToBack).is_err());
    arrange_object(&mut doc, 0, added, ArrangeOrder::BringToFront).unwrap();
    assert_eq!(order(&doc), before);
    // Back and forth does not make the page grow without end.
    let mut sizes = Vec::new();
    for _ in 0..4 {
        arrange_object(&mut doc, 0, added, ArrangeOrder::SendBackward).unwrap();
        arrange_object(&mut doc, 0, added, ArrangeOrder::BringToFront).unwrap();
        sizes.push(content(&doc).len());
    }
    assert!(sizes[3] - sizes[2] <= sizes[1] - sizes[0] && sizes[3] < sizes[0] + 600, "{sizes:?}");
}

#[test]
fn a_moved_paragraph_and_picture_keep_their_look_and_their_tags() {
    let mut doc =
        pdf("/P <</MCID 0>> BDC 1 0 0 rg BT /F1 30 Tf 20 100 Td (Tagged) Tj ET EMC /Figure <</MCID 1>> BDC q 80 0 0 80 20 80 cm /Im0 Do Q EMC \
         BT /F1 10 Tf 20 20 Td (after) Tj ET");
    let text = |doc: &Document| text_blocks(doc, 0).unwrap().into_iter().map(|b| b.text).collect::<Vec<_>>();
    let before = boxes(&doc);
    let index = text_blocks(&doc, 0).unwrap().iter().position(|b| b.text == "Tagged").unwrap();
    arrange_object(&mut doc, 0, target(ObjectKind::Text, index), ArrangeOrder::BringForward).unwrap();
    let mut doc = reopen(&doc);
    let drawn = content(&doc);
    assert!(drawn.find("/Im0").unwrap() < drawn.find("(Tagged)").unwrap(), "{drawn}");
    assert_eq!(drawn.matches("MCID 0").count(), 1, "{drawn}");
    assert!(drawn.find("MCID 0").unwrap() < drawn.find("(Tagged)").unwrap() && drawn.find("MCID 0").unwrap() > drawn.find("/Im0").unwrap());
    assert_eq!(drawn.matches("BDC").count(), drawn.matches("EMC").count());
    let mut after = text(&doc);
    after.sort();
    assert_eq!(after, ["Tagged", "after"]);
    let sorted = |mut b: Vec<(ObjectKind, [i64; 4])>| {
        b.sort();
        b
    };
    assert_eq!(sorted(boxes(&doc)), sorted(before.clone()), "nothing moved on the page");
    arrange_object(&mut doc, 0, target(ObjectKind::Image, 0), ArrangeOrder::BringToFront).unwrap();
    assert!(content(&doc).find("/Im0").unwrap() > content(&doc).find("(after)").unwrap());
    assert_eq!(sorted(boxes(&doc)), sorted(before));
}

#[test]
fn an_object_keeps_its_state_from_what_follows_it() {
    // The page is turned upside down at its own level, as browsers write theirs.
    let mut doc = pdf("1 0 0 -1 0 300 cm 1 0 0 rg 10 10 50 50 re f BT 1 0 0 -1 20 40 Tm /F1 20 Tf 0 0 1 rg (Words) Tj ET 0 g 100 10 30 30 re f");
    let before = boxes(&doc);
    let painted = order(&doc);
    for order_ in [ArrangeOrder::SendToBack, ArrangeOrder::BringForward, ArrangeOrder::BringToFront, ArrangeOrder::SendBackward] {
        arrange_object(&mut doc, 0, target(ObjectKind::Text, 0), order_).unwrap();
        assert_eq!(boxes(&doc), before, "{order_:?}");
        let (mut a, mut b) = (order(&doc), painted.clone());
        a.sort();
        b.sort();
        assert_eq!(a, b, "{order_:?}: everything where it was");
    }
}

#[test]
fn nothing_is_sent_behind_the_white_panel_it_stands_on() {
    let mut doc = pdf("0 0 1 rg 10 10 100 100 re f 1 g 5 5 250 250 re f 1 0 0 rg 20 20 50 50 re f 0 g BT /F1 20 Tf 20 40 Td (Words) Tj ET");
    let words = target(ObjectKind::Text, 0);
    arrange_object(&mut doc, 0, words, ArrangeOrder::SendToBack).unwrap();
    let drawn = content(&doc);
    assert!(drawn.find("5 5 250 250 re").unwrap() < drawn.find("(Words)").unwrap(), "{drawn}");
    assert!(drawn.find("(Words)").unwrap() < drawn.find("20 20 50 50 re").unwrap(), "{drawn}");
    for order_ in [ArrangeOrder::SendToBack, ArrangeOrder::SendBackward] {
        assert!(arrange_object(&mut doc, 0, words, order_).is_err());
    }
}

#[test]
fn the_stacking_order_leaves_marks_whole() {
    let mut doc = pdf("0.8 g 0 0 300 300 re f 0.5 g 10 10 100 100 re f");
    add_background(&mut doc, &[0], &Background { color: [1.0, 1.0, 0.0], ..Default::default() }, false).unwrap();
    add_content(&mut doc, 0, &Content::Shape(shape(ShapeKind::Ellipse { rect: [20.0, 20.0, 60.0, 60.0] }))).unwrap();
    arrange_object(&mut doc, 0, target(ObjectKind::Added, 0), ArrangeOrder::SendToBack).unwrap();
    assert_eq!(order(&doc).last(), Some(&[10, 10, 110, 110]));
    assert_eq!(marks_present(&doc), [MarkKind::Background]);
    remove_marks(&mut doc, &[0], MarkKind::Background).unwrap();
    assert!(marks_present(&doc).is_empty());
    assert_eq!(added_on(&doc, 0).len(), 1);
}

#[test]
fn a_page_with_broken_state_is_refused_whole() {
    let mut doc = pdf("Q Q 10 10 50 50 re f BT /F1 20 Tf 10 20 Td (Words) Tj ET");
    let before = content(&doc);
    assert!(arrange_object(&mut doc, 0, target(ObjectKind::Text, 0), ArrangeOrder::SendToBack).is_err());
    assert_eq!(content(&doc), before);
}

#[test]
fn bounds_follow_forms_clips_and_strokes() {
    for (drawn, expected) in [
        ("q 1 0 0 1 100 100 cm /Fm0 Do Q", Some([100, 100, 150, 150])),
        ("q 10 10 20 20 re W n 0 0 200 200 re f Q", Some([10, 10, 30, 30])),
        ("10 w 50 50 100 100 re S", Some([45, 45, 155, 155])),
        ("0 0 m 0 100 100 100 100 0 c f", Some([0, 0, 100, 75])),
        ("/GS0 gs 1 1 1 rg 10 10 20 20 re f", None),
        ("3 Tr BT /F1 20 Tf 10 20 Td (OCR) Tj ET", None),
        ("400 400 50 50 re f", None),
        ("10 10 20 20 re W n", None),
    ] {
        let found = content_bounds(&pdf(drawn), 0).unwrap().map(|b| b.map(|v| v.round() as i64));
        assert_eq!(found, expected, "{drawn}");
        assert_eq!(page_is_blank(&pdf(drawn), 0).unwrap(), expected.is_none(), "{drawn}");
    }
}

#[test]
fn what_lies_outside_a_part_is_taken_out() {
    let mut doc = pdf("q 0 0 150 300 re W n BT /F1 12 Tf 20 100 Td (kept) Tj 200 0 Td (gone) Tj -200 -50 Td (kept too) Tj ET 220 10 20 20 re f Q");
    drop_outside(&mut doc, 0, [0.0, 0.0, 150.0, 300.0]).unwrap();
    let drawn = content(&doc);
    assert!(drawn.contains("(kept)") && drawn.contains("(kept too)") && !drawn.contains("(gone)"), "{drawn}");
    assert!(!drawn.contains(" f\n"), "{drawn}");
    let blocks: Vec<[i64; 2]> = text_blocks(&doc, 0).unwrap().iter().map(|b| [b.rect[0].round() as i64, b.rect[1].round() as i64]).collect();
    assert!(blocks.iter().all(|b| (b[0] - 20).abs() <= 1), "each where it was: {blocks:?}");
}

#[test]
fn turned_bates_numbers_keep_their_margins_at_every_place() {
    for angle in [0.0, 90.0, 180.0, -45.0] {
        for slot in 0..6 {
            let mut doc = pdf("");
            let settings = BatesSettings { slot, angle, font_size: 10.0, margins: [20.0, 30.0, 40.0, 50.0], ..Default::default() };
            add_bates(&mut doc, &[0], &settings, false).unwrap();
            let b = content_bounds(&reopen(&doc), 0).unwrap().unwrap();
            let close = |a: f64, b: f64| (a - b).abs() < 6.0;
            assert!(if slot < 3 { close(b[3], 280.0) } else { close(b[1], 30.0) }, "{angle} {slot} {b:?}");
            let across = match slot % 3 {
                0 => close(b[0], 40.0),
                1 => close((b[0] + b[2]) / 2.0, 150.0),
                _ => close(b[2], 250.0),
            };
            assert!(across, "{angle} {slot} {b:?}");
        }
    }
}

#[test]
fn a_print_only_watermark_says_so_in_its_layer() {
    let mut doc = pdf("");
    let wm = Watermark { text: "COPY".into(), show_on_screen: false, ..Default::default() };
    add_watermark(&mut doc, &[0], &wm, false).unwrap();
    let doc = reopen(&doc);
    let root = doc.get(doc.root().unwrap());
    let properties = root.as_dict().unwrap().get(b"OCProperties").unwrap();
    let properties = doc.resolve(properties);
    let group = properties.as_dict().unwrap().get(b"OCGs").unwrap().as_array().unwrap()[0].clone();
    let usage = doc.resolve(&group).as_dict().unwrap().get(b"Usage").unwrap().as_dict().unwrap().clone();
    let state = |key: &[u8], name: &[u8]| usage.get(key).and_then(Object::as_dict).and_then(|d| d.name(name)).map(<[u8]>::to_vec);
    assert_eq!(state(b"View", b"ViewState").as_deref(), Some(&b"OFF"[..]));
    assert_eq!(state(b"Print", b"PrintState").as_deref(), Some(&b"ON"[..]));
    let config = properties.as_dict().unwrap().get(b"D").unwrap().as_dict().unwrap().clone();
    assert_eq!(config.get(b"OFF").and_then(Object::as_array).map(Vec::len), Some(1));
    assert_eq!(config.get(b"AS").and_then(Object::as_array).map(Vec::len), Some(2));
    assert!(content(&doc).contains("/OC /PCOC"));
}
