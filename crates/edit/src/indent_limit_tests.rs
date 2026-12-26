//! An indent stops where the paragraph would have too little room left for its text (Dokuman:
//! Increase Indent pressed 16 times on a heading squeezed it to a few letters a row and pushed the
//! rest of a lesson book's page down off its foot).
use std::sync::Arc;

use pdfcraft_cos::Document;

use super::*;

fn page(content: &str) -> Document {
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman /Encoding /WinAnsiEncoding >>".into(),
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

/// A heading over a column of text from 60 to some 260, beside a second column.
const CONTENT: &str = "BT /F1 12 Tf 60 720 Td (A heading over the column) Tj ET \
    BT /F1 10 Tf 12 TL 60 690 Td (The quick brown fox jumps over the lazy dog and) Tj T* (then everybody goes home for a warm dinner) Tj T* (with the family.) Tj ET \
    BT /F1 10 Tf 12 TL 320 720 Td (Another column stands beside it on the page and) Tj T* (has rows of its own next to the heading.) Tj ET";

fn rect(doc: &Document, block: usize) -> [f64; 4] {
    text_blocks(doc, 0).unwrap()[block].rect
}

/// Increase Indent, `times` over, of paragraph `block`.
fn indent(doc: &mut Document, block: usize, times: usize) {
    for _ in 0..times {
        rewrite_block(doc, 0, block, None, &BlockStyle { indent: Some(18.0), push_below: true, ..Default::default() }).unwrap();
    }
}

#[test]
fn an_indent_leaves_the_heading_a_third_of_its_column() {
    let mut doc = page(CONTENT);
    let column = rect(&doc, 1);
    let limit = text::indent_limit(&doc, 0, 0).unwrap().unwrap();
    assert!((column[2] - limit - (column[2] - column[0]) / 3.0).abs() < 0.1, "{limit} {column:?}");
    indent(&mut doc, 0, 2);
    assert!((rect(&doc, 0)[0] - 96.0).abs() < 0.1, "short of the limit it moves: {:?}", rect(&doc, 0));
    indent(&mut doc, 0, 14);
    let here = rect(&doc, 0);
    assert!((here[0] - limit).abs() < 0.5, "{here:?} {limit}");
    assert!(here[2] < 320.0, "it wraps before the text beside it: {here:?}");
    // More of them do nothing.
    let blocks = text_blocks(&doc, 0).unwrap();
    indent(&mut doc, 0, 3);
    assert_eq!(text_blocks(&doc, 0).unwrap(), blocks);
}

#[test]
fn an_indented_paragraph_of_several_rows_stays_on_the_page() {
    let mut doc = page(CONTENT);
    let column = rect(&doc, 1);
    indent(&mut doc, 1, 20);
    let here = rect(&doc, 1);
    assert!(here[0] > column[0] + 50.0 && here[2] <= column[2] + 1.0, "{column:?} {here:?}");
    assert!(here[2] - here[0] > 40.0 && here[1] > 500.0, "{here:?}");
}

/// Indented until its second row lies over the text of the next column, a heading moves that down
/// too, not only what it stood over before.
#[test]
fn what_lies_under_the_place_an_indent_goes_to_moves_down() {
    let mut doc = page(
        "BT /F1 12 Tf 60 720 Td (A heading that stands over the first column only) Tj ET \
         BT /F1 12 Tf 400 720 Td (A note) Tj ET \
         BT /F1 10 Tf 12 TL 60 700 Td (The quick brown fox jumps over the lazy dog) Tj T* (then everybody goes home for a warm dinner) Tj T* (with the family.) Tj ET \
         BT /F1 10 Tf 12 TL 320 700 Td (Another column stands beside it on the page and) Tj T* (has rows of its own next to the first one here.) Tj ET",
    );
    let before = text_blocks(&doc, 0).unwrap().into_iter().find(|b| b.text.starts_with("Another")).unwrap().rect;
    rewrite_block(&mut doc, 0, 0, None, &BlockStyle { indent: Some(300.0), push_below: true, ..Default::default() }).unwrap();
    let blocks = text_blocks(&doc, 0).unwrap();
    let heading = blocks.iter().find(|b| b.text.starts_with("A heading")).unwrap();
    let beside = blocks.iter().find(|b| b.text.starts_with("Another")).unwrap();
    assert_eq!(heading.rows.len(), 2, "{:?}", heading.rect);
    assert!(beside.rect[3] < before[3] - 5.0 && heading.rect[1] >= beside.rect[3] - 1.0, "{:?} {:?}", heading.rect, beside.rect);
}
