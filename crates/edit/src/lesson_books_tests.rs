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
