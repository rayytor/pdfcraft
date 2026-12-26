//! A paragraph joined onto one in another font keeps the font its letters were drawn in (Dokuman:
//! an italic paragraph of a school book, in Avenir Book Oblique, joined onto its heading in Avenir
//! Black, was drawn in Liberation Sans Italic, though the page had every letter of it).
use std::sync::Arc;

use pdfcraft_cos::Document;

use super::*;
use text::{RangeStyle, rewrite_joined, text_blocks, text_lines};

/// A heading in a black face over a paragraph of two rows in the family's oblique one.
fn page() -> Document {
    let content = "BT /F1 14 Tf 72 700 Td (Blue And Black) Tj ET \
                   BT /F2 10 Tf 72 680 Td (The son of a happy family who lives in a small house by) Tj 0 -14 Td (the sea and goes to school.) Tj ET";
    let widths = vec!["500"; 224].join(" ");
    let font = |name: &str| {
        format!(
            "<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+{name} /FirstChar 32 /LastChar 255 /Widths [{widths}] /Encoding /WinAnsiEncoding >>"
        )
    };
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R /F2 6 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        font("Avenir-Black"),
        font("Avenir-BookOblique"),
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

/// Joins the page's paragraph, now `body`, onto its heading with `typed` where they meet, as
/// Dokuman does: the body's letters have a range saying how they look. Gives the text each font shows.
fn joined(typed: &str, body: impl Fn(&str) -> String) -> (String, String) {
    let mut doc = page();
    let blocks = text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 2);
    let lines = text_lines(&doc, 0).unwrap();
    let (head, own) = (&lines[blocks[0].lines[0]], &lines[blocks[1].lines[0]]);
    assert_ne!((head.bold, head.italic), (own.bold, own.italic));
    let start = blocks[0].reflow_text.len() + typed.len();
    let text = format!("{}{typed}{}", blocks[0].reflow_text, body(&blocks[1].reflow_text));
    let range =
        RangeStyle { range: start..text.len(), bold: Some(own.bold), italic: Some(own.italic), size: Some(own.size), ..RangeStyle::default() };
    let style = BlockStyle { push_below: true, ranges: vec![range], ..BlockStyle::default() };
    let edit = rewrite_joined(&mut doc, 0, &[1], 0, &text, &style).unwrap().expect("the paragraphs are joined");
    assert!(edit.fonts.is_empty(), "no other font stood in: {:?}", edit.fonts);
    let shown = |font: &str| {
        let lines = text_lines(&doc, 0).unwrap();
        lines.iter().filter(|l| l.base_font.ends_with(font)).map(|l| l.text.as_str()).collect::<String>().replace(' ', "")
    };
    let (black, oblique) = (shown("Avenir-Black"), shown("Avenir-BookOblique"));
    assert_eq!(black.len() + oblique.len(), text.replace(' ', "").len(), "every letter is in one of the two: {black} | {oblique}");
    (black, oblique)
}

const BODY: &str = "Thesonofahappyfamilywholivesinasmallhousebytheseaandgoestoschool.";

#[test]
fn a_paragraph_joined_onto_a_heading_keeps_its_font() {
    assert_eq!(joined("", str::to_owned), ("BlueAndBlack".into(), BODY.into()));
}

#[test]
fn letters_typed_where_they_meet_are_the_headings() {
    assert_eq!(joined("Sea ", str::to_owned), ("BlueAndBlackSea".into(), BODY.into()));
}

#[test]
fn the_joined_text_edited_in_the_same_step_keeps_its_font() {
    let edited = |body: &str| body.replace("happy ", "very glad ");
    assert_eq!(joined("", edited), ("BlueAndBlack".into(), BODY.replace("happy", "veryglad")));
    // Part of it deleted with the break between the two.
    assert_eq!(joined("", |body| body["The son of ".len()..].to_owned()), ("BlueAndBlack".into(), BODY["Thesonof".len()..].into()));
}
