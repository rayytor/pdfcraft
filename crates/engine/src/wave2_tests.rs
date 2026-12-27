//! The second wave through the session: shapes, image opacity and clips, the stacking order, page
//! swaps, interleaving, resizing and splitting, the blank page check and content bounds, tiled and
//! screen-only watermarks, `<<filename>>` and Bates numbers. Each is applied, saved, opened again
//! and undone, and what matters is checked in the drawn page.

use std::sync::Arc;

use crate::{
    AddedContent, ArrangeOrder, BatesSettings, ClipShape, DocId, Edit, GradientStop, HeaderFooter, ImageEdit, MarkKind, ObjectKind, ObjectTarget,
    PageShape, Session, ShapeFill, ShapeKind, Watermark, format_bates_number,
};

const FONT: &str = "/Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >> >>";

/// A PDF of 300 × 300 pages drawing `contents`; `/Im0` is a red picture. `page` goes into each
/// page's dictionary.
fn pdf(contents: &[&str], page: &str) -> Arc<Vec<u8>> {
    pdf_with_group(contents, page, "0 0 50 50 re f")
}

/// The same with the group `/Fm0`, its own box the whole page, painting `group`.
fn pdf_with_group(contents: &[&str], page: &str, group: &str) -> Arc<Vec<u8>> {
    let n = contents.len();
    let image = 3 + 2 * n;
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 3 + i)).collect();
    let mut objs = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Kids [{}] /Count {n} /MediaBox [0 0 300 300] >>", kids.join(" ")),
    ];
    for i in 0..n {
        objs.push(format!(
            "<< /Type /Page /Parent 2 0 R /Contents {} 0 R /Resources << {FONT} /XObject << /Im0 {image} 0 R /Fm0 {} 0 R >> >> {page} >>",
            3 + n + i,
            image + 1
        ));
    }
    for c in contents {
        objs.push(format!("<< /Length {} >>\nstream\n{c}\nendstream", c.len()));
    }
    objs.push(
        "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /ASCIIHexDecode /Length 7 >>\nstream\nff0000>\nendstream".into(),
    );
    objs.push(format!("<< /Type /XObject /Subtype /Form /BBox [0 0 300 300] /Length {} >>\nstream\n{group}\nendstream", group.len()));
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
    Arc::new(out)
}

fn open(contents: &[&str]) -> (Session, DocId) {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("report.pdf", None, pdf(contents, ""), None).unwrap();
    (s, id)
}

/// The document saved and opened again.
fn reopened(s: &mut Session, id: DocId) -> DocId {
    let saved = s.save_bytes(id).unwrap();
    s.open("again.pdf", None, saved, None).unwrap()
}

fn render(s: &Session, id: DocId, page: usize) -> pdfcraft_render::RenderedPage {
    let doc = s.get(id).unwrap();
    let mut renderer = pdfcraft_render::PageRenderer::new(doc.bytes.clone(), doc.config.clone());
    let drawn = renderer.render(pdfcraft_render::RenderRequest { page, scale: 1.0, ..Default::default() });
    assert!(drawn.error.is_none(), "{:?}", drawn.error);
    drawn
}

/// The colour drawn at a point of display space (from the bottom left).
fn at(s: &Session, id: DocId, page: usize, x: u32, y: u32) -> [u8; 3] {
    let p = render(s, id, page);
    let i = (((p.height - 1 - y) * p.width + x) * 4) as usize;
    [p.rgba[i], p.rgba[i + 1], p.rgba[i + 2]]
}

fn near(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 6)
}

#[track_caller]
fn assert_colour(s: &Session, id: DocId, page: usize, (x, y): (u32, u32), colour: [u8; 3]) {
    let drawn = at(s, id, page, x, y);
    assert!(near(drawn, colour), "at ({x}, {y}) of page {page}: {drawn:?}, not {colour:?}");
}

/// A page's text, marks included.
fn page_text(s: &Session, id: DocId, page: usize) -> String {
    crate::tests::page_texts(s, id)[page].clone()
}

/// How many optional content groups the document has.
fn layers(s: &Session, id: DocId) -> usize {
    let doc = s.get(id).unwrap();
    let cos = &doc.editor.as_ref().unwrap().cos;
    let catalog = cos.get(cos.root().unwrap());
    let properties = catalog.as_dict().and_then(|c| c.get(b"OCProperties")).map(|o| cos.resolve(o));
    properties.and_then(|p| p.as_dict().and_then(|p| p.get(b"OCGs")).and_then(|g| g.as_array().map(Vec::len))).unwrap_or(0)
}

const WHITE: [u8; 3] = [255; 3];
const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];

/// A filled square without a border.
fn square(rect: [f64; 4], color: [f64; 3]) -> PageShape {
    PageShape { kind: ShapeKind::Rectangle { rect }, stroke_color: None, fill: ShapeFill::Solid(color), ..Default::default() }
}

fn shapes(s: &Session, id: DocId, page: usize) -> Vec<PageShape> {
    let added = s.get(id).unwrap().added().iter().filter(|a| a.page == page);
    added.filter_map(|a| if let AddedContent::Shape(s) = &a.content { Some(s.clone()) } else { None }).collect()
}

fn target(kind: ObjectKind, index: usize) -> ObjectTarget {
    ObjectTarget { kind, index }
}

fn texts(s: &Session, id: DocId, page: usize) -> Vec<String> {
    s.get(id).unwrap().text_blocks(page).iter().map(|b| b.text.clone()).collect()
}

#[test]
fn shapes_are_added_listed_changed_deleted_and_undone() {
    let (mut s, id) = open(&[""]);
    let gradient = PageShape {
        kind: ShapeKind::Ellipse { rect: [50.0, 50.0, 150.0, 150.0] },
        stroke_color: Some([0.0, 0.0, 1.0]),
        stroke_width: 4.0,
        fill: ShapeFill::LinearGradient {
            start: [50.0, 100.0],
            end: [150.0, 100.0],
            stops: vec![GradientStop { offset: 0.0, color: [1.0, 0.0, 0.0] }, GradientStop { offset: 1.0, color: [0.0, 1.0, 0.0] }],
        },
        ..Default::default()
    };
    s.apply(id, Edit::AddShape { page: 0, shape: gradient.clone() }).unwrap();
    assert_eq!(shapes(&s, id, 0), std::slice::from_ref(&gradient));
    let listed = s.get(id).unwrap().editable_objects(0).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!((listed[0].target, listed[0].content_type), (target(ObjectKind::Added, 0), "shape"));
    assert_eq!(listed[0].rect.map(f64::round), [48.0, 48.0, 152.0, 152.0]);
    let (left, right) = (at(&s, id, 0, 60, 100), at(&s, id, 0, 140, 100));
    assert!(left[0] > 200 && left[1] < 60 && right[1] > 200 && right[0] < 60, "{left:?} {right:?}");
    assert_colour(&s, id, 0, (55, 55), WHITE);

    let mut radial = gradient.clone();
    radial.fill = ShapeFill::RadialGradient {
        center: [100.0, 100.0],
        radius: 50.0,
        stops: vec![GradientStop { offset: 0.0, color: [0.0, 0.0, 1.0] }, GradientStop { offset: 1.0, color: [1.0, 1.0, 0.0] }],
    };
    s.apply(id, Edit::UpdateShape { page: 0, index: 0, shape: radial.clone() }).unwrap();
    let again = reopened(&mut s, id);
    assert_eq!(shapes(&s, again, 0), std::slice::from_ref(&radial));
    let centre = at(&s, again, 0, 100, 100);
    assert!(centre[2] > 240 && centre[0] < 20, "{centre:?}");
    s.undo(id).unwrap();
    assert_eq!(shapes(&s, id, 0), std::slice::from_ref(&gradient));
    s.apply(id, Edit::DeleteShape { page: 0, index: 0 }).unwrap();
    assert!(shapes(&s, id, 0).is_empty());
    s.undo(id).unwrap();
    s.undo(id).unwrap();
    assert!(s.get(id).unwrap().added().is_empty());
    assert_colour(&s, id, 0, (100, 100), WHITE);
}

#[test]
fn shape_edits_refuse_other_added_items_and_bad_values() {
    let (mut s, id) = open(&[""]);
    s.apply(id, Edit::AddText { page: 0, text: crate::AddedText { text: "note".into(), rect: [20.0, 20.0, 120.0, 40.0], ..Default::default() } })
        .unwrap();
    assert!(s.apply(id, Edit::UpdateShape { page: 0, index: 0, shape: PageShape::default() }).is_err());
    assert!(s.apply(id, Edit::DeleteShape { page: 0, index: 0 }).is_err());
    assert!(s.apply(id, Edit::DeleteShape { page: 0, index: 5 }).is_err());
    assert!(s.apply(id, Edit::AddShape { page: 4, shape: PageShape::default() }).is_err());
    for bad in [
        PageShape { opacity: 2.0, ..Default::default() },
        PageShape { stroke_width: f64::NAN, ..Default::default() },
        PageShape { kind: ShapeKind::Polygon { points: vec![[0.0, 0.0]] }, ..Default::default() },
    ] {
        assert!(s.apply(id, Edit::AddShape { page: 0, shape: bad.clone() }).is_err(), "{bad:?}");
    }
    assert_eq!(s.get(id).unwrap().added().len(), 1);
}

#[test]
fn shapes_move_copy_paste_and_delete_with_other_objects() {
    let (mut s, id) = open(&["BT /F1 20 Tf 20 250 Td (Words) Tj ET", ""]);
    s.apply(id, Edit::AddShape { page: 0, shape: square([20.0, 20.0, 60.0, 60.0], [0.0, 0.0, 1.0]) }).unwrap();
    let both = vec![target(ObjectKind::Text, 0), target(ObjectKind::Added, 0)];
    s.apply(id, Edit::MoveObjects { page: 0, objects: both.clone(), offset: [100.0, -10.0] }).unwrap();
    assert_eq!(shapes(&s, id, 0)[0].unrotated_bounds(), [120.0, 10.0, 160.0, 50.0]);
    assert_colour(&s, id, 0, (140, 30), BLUE);
    assert_colour(&s, id, 0, (30, 55), WHITE);

    // Both, then the shape alone, onto the other page: still a shape there.
    let clip = Arc::new(s.get(id).unwrap().copy_objects(0, &both).unwrap());
    s.apply(id, Edit::PasteObjects { page: 1, clip, offset: [0.0, 50.0] }).unwrap();
    assert_eq!(texts(&s, id, 1), ["Words"]);
    assert_eq!(shapes(&s, id, 1)[0].unrotated_bounds(), [120.0, 60.0, 160.0, 100.0]);
    let clip = Arc::new(s.get(id).unwrap().copy_objects(0, &both[1..]).unwrap());
    s.apply(id, Edit::PasteObjects { page: 1, clip, offset: [-100.0, 0.0] }).unwrap();
    assert_eq!(shapes(&s, id, 1).len(), 2);
    let again = reopened(&mut s, id);
    assert_colour(&s, again, 1, (140, 80), BLUE);
    assert_colour(&s, again, 1, (40, 30), BLUE);

    s.apply(id, Edit::PasteContent { page: 1, content: AddedContent::Shape(square([200.0, 200.0, 240.0, 240.0], [0.0, 1.0, 0.0])), file: None })
        .unwrap();
    assert_colour(&s, id, 1, (220, 220), GREEN);
    s.apply(id, Edit::DeleteObjects { page: 0, objects: both }).unwrap();
    assert!(shapes(&s, id, 0).is_empty() && texts(&s, id, 0).is_empty());
    s.undo(id).unwrap();
    assert_eq!((shapes(&s, id, 0).len(), texts(&s, id, 0).len()), (1, 1));
}

#[test]
fn page_images_take_an_opacity_and_a_clip_that_comes_off_again() {
    let (mut s, id) = open(&["q 100 0 0 100 100 100 cm /Im0 Do Q 0 0 1 rg 0 0 20 20 re f"]);
    let edit = |change| Edit::EditPageImage { page: 0, index: 0, change };
    s.apply(id, edit(ImageEdit::SetOpacity(0.5))).unwrap();
    assert_colour(&s, id, 0, (150, 150), [255, 128, 128]);
    assert_colour(&s, id, 0, (10, 10), BLUE);
    s.apply(id, edit(ImageEdit::SetOpacity(0.2))).unwrap();
    assert_colour(&s, id, 0, (150, 150), [255, 204, 204]);
    s.apply(id, edit(ImageEdit::SetOpacity(1.0))).unwrap();
    for (shape, outside) in [
        (ClipShape::Ellipse([100.0, 100.0, 200.0, 200.0]), (105, 105)),
        (ClipShape::RoundedRect { rect: [100.0, 100.0, 200.0, 200.0], radius: 40.0 }, (104, 104)),
        (ClipShape::Polygon(vec![[100.0, 100.0], [200.0, 100.0], [150.0, 200.0]]), (110, 190)),
        (ClipShape::Rect([120.0, 120.0, 180.0, 180.0]), (110, 150)),
    ] {
        s.apply(id, edit(ImageEdit::ClipShape(shape.clone()))).unwrap();
        let again = reopened(&mut s, id);
        assert_colour(&s, again, 0, (150, 150), RED);
        assert_colour(&s, again, 0, outside, WHITE);
        assert_colour(&s, again, 0, (10, 10), BLUE);
    }
    s.apply(id, edit(ImageEdit::RemoveCrop)).unwrap();
    assert_colour(&s, id, 0, (105, 105), RED);
    s.undo(id).unwrap();
    assert_colour(&s, id, 0, (105, 105), WHITE);
    for bad in [ImageEdit::SetOpacity(1.5), ImageEdit::SetOpacity(f64::NAN), ImageEdit::ClipShape(ClipShape::Polygon(vec![[0.0, 0.0]]))] {
        assert!(s.apply(id, edit(bad)).is_err());
    }
}

/// The picture an added image is drawn from, 1 × 1 green.
fn green() -> Arc<Vec<u8>> {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(1, 1, image::Rgba([0, 255, 0, 255])).write_to(&mut png, image::ImageFormat::Png).unwrap();
    Arc::new(png.into_inner())
}

#[test]
fn an_added_image_keeps_its_opacity() {
    let (mut s, id) = open(&[""]);
    s.apply(id, Edit::AddImage { page: 0, rect: Some([100.0, 100.0, 200.0, 200.0]), name: "g.png".into(), bytes: green() }).unwrap();
    let AddedContent::Image(mut image) = s.get(id).unwrap().added()[0].content.clone() else { panic!("an image") };
    assert_eq!(image.opacity, None);
    image.opacity = Some(0.5);
    s.apply(id, Edit::UpdateContent { page: 0, index: 0, content: AddedContent::Image(image.clone()) }).unwrap();
    let again = reopened(&mut s, id);
    assert!(matches!(&s.get(again).unwrap().added()[0].content, AddedContent::Image(i) if i.opacity == Some(0.5)));
    assert_colour(&s, again, 0, (150, 150), [128, 255, 128]);
}

#[test]
fn an_added_item_text_and_picture_change_their_order() {
    // A white page colour, a picture, then words over it; a blue square is added on top of both.
    let content = "1 1 1 rg 0 0 300 300 re f q 100 0 0 100 100 100 cm /Im0 Do Q 0 g BT /F1 60 Tf 110 130 Td (MM) Tj ET";
    let (mut s, id) = open(&[content]);
    s.apply(id, Edit::AddShape { page: 0, shape: square([120.0, 120.0, 180.0, 180.0], [0.0, 0.0, 1.0]) }).unwrap();
    let arrange = |kind, index, order| Edit::ArrangeObject { page: 0, target: target(kind, index), order };
    let before = render(&s, id, 0).rgba;
    assert_colour(&s, id, 0, (150, 175), BLUE);
    assert!(s.apply(id, arrange(ObjectKind::Added, 0, ArrangeOrder::BringToFront)).is_err(), "in front already");
    assert!(s.apply(id, arrange(ObjectKind::Added, 0, ArrangeOrder::BringForward)).is_err());

    // The picture to the front covers all; undone, all is as it was.
    s.apply(id, arrange(ObjectKind::Image, 0, ArrangeOrder::BringToFront)).unwrap();
    for at in [(105, 105), (150, 150), (195, 195)] {
        assert_colour(&s, id, 0, at, RED);
    }
    assert_eq!(texts(&s, id, 0), ["MM"], "covered, not gone");
    let again = reopened(&mut s, id);
    assert_colour(&s, again, 0, (150, 150), RED);
    s.undo(id).unwrap();
    assert_eq!(render(&s, id, 0).rgba, before);

    // The square to the back: behind the picture, but not behind the page's own colour.
    s.apply(id, arrange(ObjectKind::Added, 0, ArrangeOrder::SendToBack)).unwrap();
    assert_colour(&s, id, 0, (150, 175), RED);
    assert_eq!(shapes(&s, id, 0).len(), 1, "still a shape");
    s.apply(id, Edit::MoveObjects { page: 0, objects: vec![target(ObjectKind::Added, 0)], offset: [0.0, -110.0] }).unwrap();
    assert_colour(&s, id, 0, (150, 40), BLUE);
    s.undo(id).unwrap();

    // One step forward at a time: over the picture, then over the words.
    let letter = |s: &Session| {
        let p = render(s, id, 0);
        (120..180)
            .flat_map(|y| (120..180).map(move |x| (x, y)))
            .filter(|(x, y): &(u32, u32)| {
                let i = (((299 - y) * p.width + x) * 4) as usize;
                p.rgba[i..i + 3] == [0, 0, 0]
            })
            .count()
    };
    s.apply(id, arrange(ObjectKind::Added, 0, ArrangeOrder::BringForward)).unwrap();
    assert_colour(&s, id, 0, (150, 178), BLUE);
    assert!(letter(&s) > 100, "the words are over the square");
    s.apply(id, arrange(ObjectKind::Added, 0, ArrangeOrder::BringForward)).unwrap();
    assert_eq!(letter(&s), 0);
    assert_eq!(render(&s, id, 0).rgba, before, "back where it was");
    s.apply(id, arrange(ObjectKind::Added, 0, ArrangeOrder::SendBackward)).unwrap();
    assert!(letter(&s) > 100);

    // The words to the back: under the picture.
    s.apply(id, arrange(ObjectKind::Text, 0, ArrangeOrder::SendToBack)).unwrap();
    assert_eq!(letter(&s), 0);
    assert_eq!(texts(&s, id, 0), ["MM"]);
    assert_colour(&s, id, 0, (105, 135), RED);
    assert!(s.apply(id, arrange(ObjectKind::Text, 0, ArrangeOrder::SendToBack)).is_err(), "at the back already");
    assert!(s.apply(id, arrange(ObjectKind::Text, 7, ArrangeOrder::BringToFront)).is_err());
    let again = reopened(&mut s, id);
    assert_eq!(texts(&s, again, 0), ["MM"]);
}

#[test]
fn pages_swap_and_interleave() {
    let word = |w: &str| format!("BT /F1 20 Tf 20 250 Td ({w}) Tj ET");
    let contents: Vec<String> = ["one", "two", "three"].into_iter().map(word).collect();
    let (mut s, id) = open(&contents.iter().map(String::as_str).collect::<Vec<_>>());
    let all = |s: &Session, id| (0..s.get(id).unwrap().info.pages.len()).flat_map(|p| texts(s, id, p)).collect::<Vec<_>>();
    s.apply(id, Edit::SwapPages { a: 0, b: 2 }).unwrap();
    assert_eq!(all(&s, id), ["three", "two", "one"]);
    let again = reopened(&mut s, id);
    assert_eq!(all(&s, again), ["three", "two", "one"]);
    s.undo(id).unwrap();
    assert_eq!(all(&s, id), ["one", "two", "three"]);
    assert!(s.apply(id, Edit::SwapPages { a: 0, b: 3 }).is_err());

    let backs = [word("a"), word("b")];
    let bytes = pdf(&backs.iter().map(String::as_str).collect::<Vec<_>>(), "");
    let interleave = |reverse_second| Edit::InterleavePages { name: "backs.pdf".into(), bytes: bytes.clone(), reverse_second };
    s.apply(id, interleave(false)).unwrap();
    assert_eq!(all(&s, id), ["one", "a", "two", "b", "three"]);
    s.undo(id).unwrap();
    s.apply(id, interleave(true)).unwrap();
    let again = reopened(&mut s, id);
    assert_eq!(all(&s, again), ["one", "b", "two", "a", "three"]);
    s.undo(id).unwrap();
    assert_eq!(all(&s, id), ["one", "two", "three"]);
}

#[test]
fn blank_pages_and_content_bounds() {
    let (mut s, id) = open(&[
        "",
        "BT /F1 20 Tf 20 250 Td (Words) Tj ET",
        // A white page, white words, invisible words, spaces and an empty clip: nothing to see.
        "1 g 0 0 300 300 re f BT /F1 20 Tf 20 250 Td (Words) Tj 3 Tr 0 g (Hidden) Tj 0 Tr (   ) Tj ET q 0 0 0 0 re W n 0 0 50 50 re f Q",
        "q 100 0 0 50 100 120 cm /Im0 Do Q",
        "1 0 0 RG 4 w 50 60 m 250 60 l S",
        "0.9 g 0 0 300 300 re f 1 g 100 100 50 50 re f",
    ]);
    let doc = s.get(id).unwrap();
    assert_eq!(doc.detect_blank_pages(), [0, 2]);
    assert_eq!((doc.content_bounds(0), doc.content_bounds(2), doc.content_bounds(99)), (None, None, None));
    let words = doc.content_bounds(1).unwrap();
    assert!((words[0] - 20.0).abs() < 3.0 && words[1] > 240.0 && words[2] < 85.0 && words[3] < 270.0, "{words:?}");
    assert_eq!(doc.content_bounds(3), Some([100.0, 120.0, 200.0, 170.0]));
    assert_eq!(doc.content_bounds(4).map(|b| [b[1], b[3]]), Some([58.0, 62.0]));
    assert_eq!(doc.content_bounds(5), Some([100.0, 100.0, 150.0, 150.0]), "white on a grey page");
    // An added shape and a comment both make a page not blank.
    s.apply(id, Edit::AddShape { page: 0, shape: square([10.0, 10.0, 30.0, 40.0], [0.0; 3]) }).unwrap();
    assert_eq!(s.get(id).unwrap().detect_blank_pages(), [2]);
    assert_eq!(s.get(id).unwrap().content_bounds(0), Some([10.0, 10.0, 30.0, 40.0]));
    let commented = s.open("c.pdf", None, pdf(&[""], "/Annots [<< /Type /Annot /Subtype /Square /Rect [10 10 50 50] >>]"), None).unwrap();
    assert!(s.get(commented).unwrap().detect_blank_pages().is_empty());
    let linked = s.open("l.pdf", None, pdf(&[""], "/Annots [<< /Type /Annot /Subtype /Link /Rect [10 10 50 50] >>]"), None).unwrap();
    assert_eq!(s.get(linked).unwrap().detect_blank_pages(), [0]);
}

#[test]
fn a_group_is_what_it_paints_not_its_box() {
    // A book's header as InDesign writes it: a group whose own box is the page. The white
    // rectangle behind it can't be seen.
    let header = "1 g 0 0 300 300 re f 0 0 1 rg 200 270 80 20 re f 150 275 40 10 re f";
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("h.pdf", None, pdf_with_group(&["/Fm0 Do 20 100 m 250 100 l S"], "", header), None).unwrap();
    let parts = |s: &Session| s.get(id).unwrap().group_parts(0).unwrap();
    assert_eq!(s.get(id).unwrap().page_images(0)[0].rect, [0.0, 0.0, 300.0, 300.0]);
    assert_eq!(parts(&s), [(0, vec![[200.0, 270.0, 280.0, 290.0], [150.0, 275.0, 190.0, 285.0]])]);
    // It turns about its own middle (215, 280), not the page's.
    s.apply(id, Edit::EditPageImage { page: 0, index: 0, change: ImageEdit::Rotate(2) }).unwrap();
    let turned: Vec<[i64; 4]> = parts(&s)[0].1.iter().map(|b| b.map(|v| v.round() as i64)).collect();
    assert_eq!(turned, [[150, 270, 230, 290], [240, 275, 280, 285]]);
    // A background that can be seen is part of the group.
    let id = s.open("b.pdf", None, pdf_with_group(&["/Fm0 Do"], "", "0.9 g 0 0 300 300 re f"), None).unwrap();
    assert_eq!(s.get(id).unwrap().group_parts(0).unwrap(), [(0, vec![[0.0, 0.0, 300.0, 300.0]])]);
}

#[test]
fn resizing_scales_the_content_the_comments_and_the_added_items() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let file = pdf(&["q 100 0 0 100 0 0 cm /Im0 Do Q", ""], "/Annots [<< /Type /Annot /Subtype /Square /Rect [100 100 200 200] >>]");
    let id = s.open("r.pdf", None, file, None).unwrap();
    s.apply(id, Edit::AddShape { page: 0, shape: square([200.0, 200.0, 300.0, 300.0], [0.0, 0.0, 1.0]) }).unwrap();
    // Twice as wide, half as high: scaled by a half and centred.
    s.apply(id, Edit::ResizePages { pages: vec![0], width: 600.0, height: 150.0, scale_content: true }).unwrap();
    let again = reopened(&mut s, id);
    for id in [id, again] {
        let page = &s.get(id).unwrap().info.pages[0];
        assert_eq!((page.width, page.height), (600.0, 150.0));
        assert_colour(&s, id, 0, (230, 5), RED);
        assert_colour(&s, id, 0, (280, 5), WHITE);
        assert_colour(&s, id, 0, (370, 145), BLUE);
        assert_eq!(shapes(&s, id, 0)[0].unrotated_bounds(), [325.0, 100.0, 375.0, 150.0]);
        assert_eq!(s.get(id).unwrap().info.pages[1].width, 300.0, "the other page is as it was");
    }
    // The shape is where it is listed: it moves as any other.
    s.apply(again, Edit::MoveObjects { page: 0, objects: vec![target(ObjectKind::Added, 0)], offset: [-300.0, 0.0] }).unwrap();
    assert_colour(&s, again, 0, (50, 125), BLUE);
    s.undo(id).unwrap();
    assert_eq!(s.get(id).unwrap().info.pages[0].width, 300.0);
    assert_eq!(shapes(&s, id, 0)[0].unrotated_bounds(), [200.0, 200.0, 300.0, 300.0]);

    s.apply(id, Edit::ResizePages { pages: vec![0, 1], width: 400.0, height: 500.0, scale_content: false }).unwrap();
    assert_colour(&s, id, 0, (50, 50), RED);
    assert_colour(&s, id, 0, (250, 250), BLUE);
    for (width, height) in [(0.0, 100.0), (f64::NAN, 100.0), (100.0, -5.0)] {
        assert!(s.apply(id, Edit::ResizePages { pages: vec![0], width, height, scale_content: true }).is_err());
    }
}

#[test]
fn what_a_crop_cut_off_stays_cut_off_when_the_page_is_resized() {
    // The picture covers the whole page, of which a 100 × 200 part shows; a comment lies beside it.
    let file = || {
        pdf(
            &["q 300 0 0 300 0 0 cm /Im0 Do Q"],
            "/CropBox [100 100 200 300] /Annots [<< /Type /Annot /Subtype /Square /Rect [60 150 90 200] >> << /Type /Annot /Subtype /Square /Rect [120 150 150 200] >>]",
        )
    };
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("r.pdf", None, file(), None).unwrap();
    s.apply(id, Edit::AddShape { page: 0, shape: square([-40.0, 20.0, -10.0, 60.0], [0.0, 0.0, 1.0]) }).unwrap();
    s.apply(id, Edit::AddShape { page: 0, shape: square([10.0, 20.0, 40.0, 60.0], [0.0, 0.0, 1.0]) }).unwrap();
    let comments = |s: &Session, id| s.get(id).unwrap().info.annotations.len();
    assert_eq!(comments(&s, id), 2);
    // Scaled by two and centred: free room of 100 to the left and to the right.
    s.apply(id, Edit::ResizePages { pages: vec![0], width: 400.0, height: 400.0, scale_content: true }).unwrap();
    let again = reopened(&mut s, id);
    for id in [id, again] {
        assert_colour(&s, id, 0, (200, 350), RED);
        assert_colour(&s, id, 0, (150, 80), BLUE);
        assert_colour(&s, id, 0, (50, 350), WHITE);
        assert_colour(&s, id, 0, (350, 80), WHITE);
        assert_colour(&s, id, 0, (50, 80), WHITE);
        assert_eq!(shapes(&s, id, 0).len(), 1, "the shape in the part cut off went");
        assert_eq!(comments(&s, id), 1, "and so did the comment there");
    }
    s.undo(id).unwrap();
    assert_eq!((shapes(&s, id, 0).len(), comments(&s, id)), (2, 2));
    assert_eq!(s.get(id).unwrap().info.pages[0].width, 100.0);

    // Not scaled: the part that shows is at the lower left.
    s.apply(id, Edit::ResizePages { pages: vec![0], width: 400.0, height: 400.0, scale_content: false }).unwrap();
    assert_colour(&s, id, 0, (50, 150), RED);
    assert_colour(&s, id, 0, (25, 40), BLUE);
    assert_colour(&s, id, 0, (150, 150), WHITE);
    assert_colour(&s, id, 0, (50, 250), WHITE);
}

#[test]
fn a_page_splits_into_its_parts_in_reading_order() {
    let content = "BT /F1 12 Tf 20 250 Td (top left) Tj 150 0 Td (top right) Tj -150 -200 Td (low left) Tj 150 0 Td (low right) Tj ET";
    for rotate in [0, 90] {
        let mut s = Session::new().with_clock(|| 1_700_000_000);
        let id = s.open("s.pdf", None, pdf(&[content, ""], &format!("/Rotate {rotate}")), None).unwrap();
        // In display space: across the cut, so both upper parts show half of it.
        s.apply(id, Edit::AddShape { page: 0, shape: square([140.0, 200.0, 160.0, 220.0], [0.0, 0.0, 1.0]) }).unwrap();
        s.apply(id, Edit::SplitPage { page: 0, vertical_cuts: vec![0.5], horizontal_cuts: vec![0.5] }).unwrap();
        let again = reopened(&mut s, id);
        let words: Vec<_> = (0..4).flat_map(|p| texts(&s, again, p)).collect();
        // A page turned clockwise shows its lower left corner at the top left.
        let order = if rotate == 0 { ["top left", "top right", "low left", "low right"] } else { ["low left", "top left", "low right", "top right"] };
        assert_eq!(words, order, "rotated {rotate}: each part holds its own words only");
        let doc = s.get(again).unwrap();
        assert_eq!(doc.info.pages.len(), 5);
        assert_eq!((doc.info.pages[0].width, doc.info.pages[0].height), (150.0, 150.0));
        assert_colour(&s, again, 0, (145, 60), BLUE);
        assert_colour(&s, again, 1, (5, 60), BLUE);
        assert_eq!((0..4).map(|p| shapes(&s, again, p).len()).collect::<Vec<_>>(), [1, 1, 0, 0]);
        s.undo(id).unwrap();
        assert_eq!(s.get(id).unwrap().info.pages.len(), 2);
        assert!(s.apply(id, Edit::SplitPage { page: 0, vertical_cuts: vec![1.5], horizontal_cuts: vec![] }).is_err());
        assert!(s.apply(id, Edit::SplitPage { page: 9, vertical_cuts: vec![0.5], horizontal_cuts: vec![] }).is_err());
    }
}

#[test]
fn a_header_names_the_file() {
    let (mut s, id) = open(&["", ""]);
    let mut settings = HeaderFooter::default();
    settings.text[0] = "File: <<filename>>".into();
    s.apply(id, Edit::AddHeaderFooter { pages: vec![0], settings: settings.clone(), replace: false }).unwrap();
    settings.filename = Some("Other name".into());
    s.apply(id, Edit::AddHeaderFooter { pages: vec![1], settings, replace: false }).unwrap();
    let again = reopened(&mut s, id);
    let words = |p| page_text(&s, again, p);
    assert!(words(0).contains("File: report.pdf"), "{}", words(0));
    assert!(words(1).contains("File: Other name"), "{}", words(1));
}

#[test]
fn a_tiled_watermark_covers_the_page_and_can_be_for_one_medium() {
    let (mut s, id) = open(&["", ""]);
    let tiled = Watermark { text: "DRAFT".into(), tiled: true, tile_spacing: [10.0, 10.0], font_size: 20.0, opacity: 1.0, ..Default::default() };
    s.apply(id, Edit::AddWatermark { pages: vec![0], settings: tiled.clone(), replace: false, file: None }).unwrap();
    let inked = |s: &Session, id, page| {
        // Which of the sixteen 75 pt squares of the page have ink.
        let p = render(s, id, page);
        (0..16)
            .filter(|k| {
                (0..75 * 75).any(|i| {
                    let (x, y) = ((k % 4) * 75 + i % 75, (k / 4) * 75 + i / 75);
                    p.rgba[((y * p.width + x) * 4 + 1) as usize] < 200
                })
            })
            .count()
    };
    assert_eq!(inked(&s, id, 0), 16, "every part of the page");
    let once = Watermark { tiled: false, font_size: 20.0, ..tiled.clone() };
    s.apply(id, Edit::AddWatermark { pages: vec![1], settings: once, replace: false, file: None }).unwrap();
    assert!(inked(&s, id, 1) <= 4);
    assert!(layers(&s, id) == 0);

    for (screen, print) in [(true, false), (false, true)] {
        let (mut s, id) = open(&[""]);
        let settings = Watermark { show_on_screen: screen, show_in_print: print, ..tiled.clone() };
        s.apply(id, Edit::AddWatermark { pages: vec![0], settings: settings.clone(), replace: false, file: None }).unwrap();
        let again = reopened(&mut s, id);
        assert_eq!(inked(&s, again, 0) > 0, screen, "screen {screen}");
        assert_eq!(layers(&s, again), 1);
        s.apply(again, Edit::AddWatermark { pages: vec![0], settings, replace: true, file: None }).unwrap();
        assert_eq!(layers(&s, again), 1, "one layer, however often it is updated");
        s.apply(again, Edit::RemoveMarks { kind: MarkKind::Watermark }).unwrap();
        assert!(layers(&s, again) == 0, "gone with its watermark");
        s.undo(id).unwrap();
        assert!(layers(&s, id) == 0);
    }
    let nowhere = Watermark { show_on_screen: false, show_in_print: false, ..tiled.clone() };
    assert!(s.apply(id, Edit::AddWatermark { pages: vec![0], settings: nowhere, replace: false, file: None }).is_err());
    let dense = Watermark { font_size: 0.5, tile_spacing: [0.0; 2], ..tiled };
    assert!(s.apply(id, Edit::AddWatermark { pages: vec![0], settings: dense, replace: false, file: None }).is_err());
}

#[test]
fn bates_numbers_are_marks_of_their_own() {
    assert_eq!(format_bates_number(42, 6, "ABC-", "-X"), "ABC-000042-X");
    assert_eq!(format_bates_number(-3, 1, "", ""), "000");
    assert_eq!(format_bates_number(12345, 3, "", ""), "12345");

    let (mut s, id) = open(&["", "", ""]);
    let mut header = HeaderFooter::default();
    header.text[1] = "Title".into();
    s.apply(id, Edit::AddHeaderFooter { pages: vec![0, 1, 2], settings: header, replace: false }).unwrap();
    let settings = BatesSettings { prefix: "N".into(), start: 2, step: -1, ..Default::default() };
    let add = |settings, replace| Edit::AddBates { pages: vec![0, 1, 2], settings, replace };
    s.apply(id, add(settings.clone(), false)).unwrap();
    let again = reopened(&mut s, id);
    for id in [id, again] {
        assert_eq!(s.get(id).unwrap().marks(), [MarkKind::HeaderFooter, MarkKind::Bates]);
        for (page, number) in ["N000002", "N000001", "N000000"].into_iter().enumerate() {
            let text = page_text(&s, id, page);
            assert!(text.contains(number) && text.contains("Title"), "{text}");
        }
    }
    s.apply(id, add(BatesSettings { start: 10, step: 5, angle: 90.0, slot: 0, ..settings.clone() }, true)).unwrap();
    let text = page_text(&s, id, 1);
    assert!(text.contains("N000015") && !text.contains("N000001"), "{text}");
    // At the top left, turned: half an inch from both edges.
    let b = s.get(id).unwrap().content_bounds(0).unwrap();
    assert!((b[0] - 36.0).abs() < 2.0, "{b:?}");

    s.apply(id, Edit::RemoveMarksOnPages { pages: vec![0, 2], kind: MarkKind::Bates }).unwrap();
    let left: Vec<bool> = (0..3).map(|p| page_text(&s, id, p).contains("N0000")).collect();
    assert_eq!(left, [false, true, false]);
    assert!(page_text(&s, id, 0).contains("Title"), "the header stays");
    assert!(s.apply(id, Edit::RemoveMarksOnPages { pages: vec![0], kind: MarkKind::Bates }).is_err());
    s.apply(id, Edit::RemoveMarks { kind: MarkKind::Bates }).unwrap();
    assert_eq!(s.get(id).unwrap().marks(), [MarkKind::HeaderFooter]);
    s.undo(id).unwrap();
    s.undo(id).unwrap();
    assert!(page_text(&s, id, 0).contains("N000010"));
    for bad in [
        BatesSettings { digits: 2, ..settings.clone() },
        BatesSettings { slot: 6, ..settings.clone() },
        BatesSettings { font_size: 0.0, ..settings.clone() },
        BatesSettings { start: -1, ..settings },
    ] {
        assert!(s.apply(id, add(bad, false)).is_err());
    }
}
