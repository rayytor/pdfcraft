//! Faults lesson books showed when Dokuman edited them: a hyphen drawn in a text object of its
//! own split a paragraph in two, and a paragraph that grew didn't push down the drop shadows of
//! the pictures under it (InDesign writes their form's box top corner first, and draws them
//! through a soft mask).

use super::*;

/// A page showing `content` with font `/T1` (every glyph half an em wide), form `/Fm1` (a grey
/// box, `bbox` its `/BBox`) and graphics state `/GS1` (a soft mask).
fn book_page(content: &str, bbox: &str) -> Document {
    let widths = vec!["500"; 91].join(" ");
    let shadow = "0.5 g 72 576 128 100 re f";
    let mask = "1 g 0 0 600 800 re f";
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /T1 5 0 R >> /XObject << /Fm1 6 0 R >> /ExtGState << /GS1 7 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!("<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+Times /FirstChar 32 /LastChar 122 /Widths [{widths}] /Encoding /WinAnsiEncoding >>"),
        format!("<< /Type /XObject /Subtype /Form /BBox {bbox} /Length {} >>\nstream\n{shadow}\nendstream", shadow.len()),
        "<< /Type /ExtGState /SMask << /Type /Mask /S /Luminosity /G 8 0 R >> >>".into(),
        format!("<< /Type /XObject /Subtype /Form /BBox [0 0 600 800] /Group << /S /Transparency /CS /DeviceGray >> /Length {} >>\nstream\n{mask}\nendstream", mask.len()),
    ];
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

const PARAGRAPH: &str = "BT /T1 10 Tf 1 0 0 1 72 700 Tm (aaaaa bbbbb ccccc ddddd) Tj 1 0 0 1 72 688 Tm (eeeee) Tj ET\n";

/// A draft that takes the paragraph two rows more.
fn grow(doc: &mut Document) -> f64 {
    let before = text::text_blocks(doc, 0).unwrap()[0].rect;
    let draft = "zzzzz yyyyy xxxxx wwwww vvvvv uuuuu tttt aaaaa bbbbb ccccc ddddd eeeee";
    let style = text::BlockStyle { push_below: true, ..Default::default() };
    text::rewrite_block(doc, 0, 0, Some(draft), &style).unwrap();
    let after = text::text_blocks(doc, 0).unwrap()[0].rect;
    before[1] - after[1]
}

/// InDesign draws the hyphen of a word a wrap splits in a text object of its own, touching the
/// word: that is no separate label (#594), so the row and the paragraph go on past it. (A lesson
/// book's paragraph ended at the hyphen; its last row was another paragraph, which a rewrite of
/// the first then drew over.)
#[test]
fn a_hyphen_in_a_text_object_of_its_own_continues_its_row() {
    // The row has word spacing and the hyphen none, so they are two lines (as in the book).
    let content = "BT /T1 10 Tf 0.1 Tw 1 0 0 1 72 700 Tm (aaaaa bbbbb ccccc dd) Tj ET BT /T1 10 Tf 0 Tw 1 0 0 1 172.3 700 Tm (-) Tj ET BT /T1 10 Tf 1 0 0 1 72 688 Tm (ddd eeeee) Tj ET";
    assert_eq!(text::text_lines(&book_page(content, "[0 0 1 1]"), 0).unwrap().len(), 3);
    let doc = book_page(content, "[0 0 1 1]");
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    assert_eq!(blocks[0].reflow_text, "aaaaa bbbbb ccccc ddddd eeeee");
}

/// A form whose `/BBox` names its top corner first is still a picture: it is listed, and a
/// paragraph that grows over it pushes it down.
#[test]
fn a_form_whose_box_names_its_top_corner_first_moves_down_under_a_growing_paragraph() {
    let mut doc = book_page(&format!("{PARAGRAPH}q /Fm1 Do Q"), "[72 676 200 576]");
    let images = images::page_images(&doc, 0).unwrap();
    assert_eq!(images.len(), 1, "{images:?}");
    assert_eq!(images[0].rect, [72.0, 576.0, 200.0, 676.0]);
    let grown = grow(&mut doc);
    assert!(grown > 10.0, "{grown}");
    let moved = images::page_images(&reopen(&doc), 0).unwrap()[0].rect;
    assert!((moved[3] - (676.0 - grown)).abs() < 0.01, "{moved:?} after growing {grown}");
}

/// A picture drawn through a soft mask (a drop shadow) moves with the scope that sets the mask:
/// the mask is placed by the transform in force at its `gs`, so moving only the `Do` left the
/// mask where it was and cut the shadow off.
#[test]
fn a_picture_drawn_through_a_soft_mask_moves_with_its_mask() {
    let mut doc = book_page(&format!("{PARAGRAPH}q /GS1 gs /Fm1 Do Q"), "[72 576 200 676]");
    let grown = grow(&mut doc);
    let doc = reopen(&doc);
    let moved = images::page_images(&doc, 0).unwrap()[0].rect;
    assert!((moved[3] - (676.0 - grown)).abs() < 0.01, "{moved:?} after growing {grown}");
    let content = String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned();
    let ops = pdfcraft_content::parse(content.as_bytes()).ops;
    let gs = ops.iter().position(|op| op.is("gs")).expect("gs");
    let cm = ops.iter().position(|op| op.is("cm")).expect("a cm moves the picture");
    assert!(cm < gs, "the move comes before the mask is set: {content}");
}

/// A tagged page (one `/P` element, object 7, whose children are `elements`) showing `content`
/// with font `/T1`; `parents` is the page's `/ParentTree` array.
fn tagged_page(content: &str, parents: &str, elements: &[&str]) -> Document {
    let widths = vec!["500"; 91].join(" ");
    let mut objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 6 0 R /MarkInfo << /Marked true >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /StructParents 0 /Resources << /Font << /T1 5 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!(
            "<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+Times /FirstChar 32 /LastChar 122 /Widths [{widths}] /Encoding /WinAnsiEncoding >>"
        ),
        format!("<< /Type /StructTreeRoot /K [7 0 R] /ParentTree << /Nums [0 {parents}] >> >>"),
    ];
    objs.extend(elements.iter().map(|e| e.to_string()));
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

/// A law report tags the hyphen of each split word `/HyphenSpan`, a child of the paragraph's `/P`
/// element, with its own `/MCID`, outside the `/P` sequences of the words. The structure tree
/// puts it in the paragraph; read as no paragraph's, it cut the paragraph at every split word.
#[test]
fn a_tagged_hyphen_is_in_the_paragraph_its_structure_element_is() {
    let content = "BT /T1 10 Tf 1 0 0 1 72 700 Tm /P <</MCID 0>> BDC (aaaaa bbbbb ccccc dd) Tj EMC \
                   /HyphenSpan <</MCID 1>> BDC (-) Tj EMC 1 0 0 1 72 688 Tm /P <</MCID 2>> BDC (ddd eeeee) Tj EMC ET";
    let doc = tagged_page(
        content,
        "[7 0 R 8 0 R 7 0 R]",
        &["<< /Type /StructElem /S /P /P 6 0 R /Pg 3 0 R /K [0 8 0 R 2] >>", "<< /Type /StructElem /S /HyphenSpan /P 7 0 R /Pg 3 0 R /K 1 >>"],
    );
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    assert_eq!(blocks[0].reflow_text, "aaaaa bbbbb ccccc ddddd eeeee");
}

/// A formula's letter drawn after the words that name it, a little lower ('… birleştirilirse'
/// and then 'F' of 'FM'): it ends near where the row ends, but it starts past the row's end, so
/// it is no row of that paragraph.
#[test]
fn a_letter_beside_the_end_of_a_row_and_a_little_lower_is_not_its_next_row() {
    let content = "BT /T1 10 Tf 1 0 0 1 56.7 218 Tm (Cc ve Gg noktalari birlestirilirse ) Tj ET \
                   BT /T1 10 Tf 1 0 0 1 235.2 209.4 Tm (F) Tj ET";
    let doc = book_page(content, "[0 0 1 1]");
    let blocks = text::text_blocks(&doc, 0).unwrap();
    let words = blocks.iter().find(|b| b.text.contains("noktalari")).expect("the row");
    assert_eq!(words.rows.len(), 1, "{blocks:?}");
}

/// Dokuman, a lesson book's "e ⇥ Discuss the values …": an item whose one row runs from its label
/// at the left edge to the right edge has its middle near the page's, and was taken for a centred
/// title because the page's commonest left edge is the items' text, not their labels. Shortened by
/// a few words, it then stood in the middle of the column. Other rows start where it does (the
/// labels of the other items), which a centred title's edge does not: it stays at the left.
#[test]
fn a_full_width_item_that_starts_where_other_items_do_is_not_a_centred_title() {
    let wide = "e   Discuss aaaaa bbbbb ccccc ddddd eeeee fffff ggggg hhhhh iiiii jjjjj kkkkk lllll mmmmm nnnnn";
    let content = format!(
        "BT /T1 10 Tf 1 0 0 1 60 700 Tm (d   Work in pairs) Tj ET\n\
         BT /T1 10 Tf 1 0 0 1 80 680 Tm (first body row) Tj ET BT /T1 10 Tf 1 0 0 1 80 660 Tm (second body row) Tj ET\n\
         BT /T1 10 Tf 1 0 0 1 80 640 Tm (third body row) Tj ET\n\
         BT /T1 10 Tf 1 0 0 1 60 600 Tm ({wide}) Tj ET"
    );
    let mut doc = book_page(&content, "[0 0 1 1]");
    let blocks = text::text_blocks(&doc, 0).unwrap();
    let index = blocks.iter().position(|b| b.editor_text.starts_with("e ")).expect("the item");
    let before = blocks[index].rect;
    assert!(((before[0] + before[2]) / 2.0 - 300.0).abs() < 10.0, "its middle is near the page's: {before:?}");
    let draft = blocks[index].editor_text.replacen("ccccc ddddd eeeee ", "", 1);
    text::rewrite_block(&mut doc, 0, index, Some(&draft), &text::BlockStyle { push_below: true, ..Default::default() }).unwrap();
    let after = text::text_blocks(&reopen(&doc), 0).unwrap().into_iter().find(|b| b.editor_text.starts_with("e ")).expect("the item").rect;
    assert!((after[0] - before[0]).abs() < 0.01, "it starts where it did: {before:?} -> {after:?}");
    assert!(before[2] - after[2] > 80.0, "and ends earlier: {before:?} -> {after:?}");
}
