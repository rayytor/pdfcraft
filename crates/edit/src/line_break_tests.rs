//! A line break typed inside a paragraph (U+2028, Shift+Enter in Dokuman), in a draft that also has
//! a line end of its own (Enter): the line end starts a paragraph, the line break only a row of
//! the same paragraph, at its pitch and without a paragraph's indent or gap.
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

/// A paragraph of four rows 14 pt apart, its first row indented by 20 pt (alone on its page, so a
/// paragraph typed into it gets no gap of its own).
fn paragraph() -> Document {
    let rows = [
        "The quick brown fox jumps over the lazy dog",
        "the sun sets slowly behind the hills and then",
        "everybody goes home for a warm dinner with the",
        "family and the dog sleeps by the stove.",
    ];
    let mut content = String::from("BT /F1 10 Tf ");
    for (r, row) in rows.iter().enumerate() {
        let x = if r == 0 { 92 } else { 72 };
        content.push_str(&format!("1 0 0 1 {x} {} Tm ({row}) Tj ", 700 - 14 * r));
    }
    content.push_str("ET");
    page(&content)
}

/// Where the word `word` starts: its first letter's x and its baseline.
fn word_at(doc: &Document, word: &str) -> (f64, f64) {
    let lines = text_lines(doc, 0).unwrap();
    lines
        .iter()
        .find_map(|l| {
            let at = l.text.find(word)?;
            let i = l.text[..at].chars().count();
            Some((*l.char_x.get(i)?, l.baseline()[1]))
        })
        .unwrap()
}

fn typed(doc: &Document, marks: &[(&str, char)]) -> String {
    let mut text = text_blocks(doc, 0).unwrap()[0].reflow_text.clone();
    for (before, mark) in marks {
        let at = text.find(before).unwrap();
        let head = text[..at].trim_end().to_string();
        text = format!("{head}{mark}{}", &text[at..]);
    }
    text
}

#[test]
fn a_line_break_among_line_ends_stays_a_row_of_its_paragraph() {
    let mut doc = paragraph();
    let (_, sets) = word_at(&doc, "sets");
    let draft = typed(&doc, &[("slowly", '\u{2028}'), ("dinner", '\n')]);
    let style = BlockStyle { paragraphs: true, push_below: true, list_item: true, ..Default::default() };
    rewrite_block(&mut doc, 0, 0, Some(&draft), &style).unwrap();

    let blocks = text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 2, "{blocks:#?}");
    assert!(blocks[0].reflow_text.contains("sets\nslowly"), "{:?}", blocks[0].reflow_text);
    assert!(blocks[1].reflow_text.starts_with("dinner"), "{:?}", blocks[1].reflow_text);
    // The row after the line break: one pitch down, at the paragraph's left edge, not indented
    // as a paragraph's first row is.
    let (x, y) = word_at(&doc, "slowly");
    assert!((sets - y - 14.0).abs() < 0.05, "the row after the break is {} pt down", sets - y);
    assert!((x - 72.0).abs() < 0.05, "the row after the break starts at {x}");
    // The line end still starts a paragraph of its own, indented as the paragraph's first row.
    let (dx, _) = word_at(&doc, "dinner");
    assert!((dx - 92.0).abs() < 0.05, "the paragraph typed starts at {dx}");
}

#[test]
fn a_line_break_alone_is_a_row_of_the_same_paragraph() {
    let mut doc = paragraph();
    let (_, sets) = word_at(&doc, "sets");
    let draft = typed(&doc, &[("slowly", '\u{2028}')]);
    let style = BlockStyle { paragraphs: true, push_below: true, list_item: true, ..Default::default() };
    rewrite_block(&mut doc, 0, 0, Some(&draft), &style).unwrap();
    let blocks = text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "{blocks:#?}");
    assert!(blocks[0].reflow_text.contains("sets\nslowly"), "{:?}", blocks[0].reflow_text);
    let (x, y) = word_at(&doc, "slowly");
    assert!((sets - y - 14.0).abs() < 0.05, "the row after the break is {} pt down", sets - y);
    assert!((x - 72.0).abs() < 0.05, "{x}");
}

/// The line break read back from the file (a `\n` after a `/PCHard` break) is still one when a
/// line end is typed later in the same paragraph: only the line end starts a paragraph.
#[test]
fn a_line_break_read_back_stays_one_when_a_line_end_is_typed() {
    let mut doc = paragraph();
    let style = BlockStyle { paragraphs: true, push_below: true, list_item: true, ..Default::default() };
    let draft = typed(&doc, &[("slowly", '\u{2028}')]);
    rewrite_block(&mut doc, 0, 0, Some(&draft), &style).unwrap();
    let (_, sets) = word_at(&doc, "sets");
    // As Dokuman starts a visit: the paragraph's text as the page gives it back.
    let draft = typed(&doc, &[("dinner", '\n')]);
    assert!(draft.contains("sets\nslowly"), "{draft:?}");
    rewrite_block(&mut doc, 0, 0, Some(&draft), &style).unwrap();

    let blocks = text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 2, "{blocks:#?}");
    assert!(blocks[0].reflow_text.contains("sets\nslowly"), "{:?}", blocks[0].reflow_text);
    let (x, y) = word_at(&doc, "slowly");
    assert!((sets - y - 14.0).abs() < 0.05, "the row after the break is {} pt down", sets - y);
    assert!((x - 72.0).abs() < 0.05, "{x}");
    let (dx, _) = word_at(&doc, "dinner");
    assert!((dx - 92.0).abs() < 0.05, "the paragraph typed starts at {dx}");
}

/// A line break typed after the paragraph's last letter is an empty row at its end, as a line end
/// there is: it is written, and read back.
#[test]
fn a_line_break_at_the_end_is_an_empty_row_of_the_paragraph() {
    for paragraphs in [false, true] {
        let mut doc = paragraph();
        let style = BlockStyle { paragraphs, push_below: true, list_item: true, ..Default::default() };
        let draft = format!("{}\u{2028}", text_blocks(&doc, 0).unwrap()[0].reflow_text);
        rewrite_block(&mut doc, 0, 0, Some(&draft), &style).unwrap();
        let blocks = text_blocks(&doc, 0).unwrap();
        assert_eq!(blocks.len(), 1, "{blocks:#?}");
        assert!(blocks[0].reflow_text.ends_with("stove.\n"), "{:?}", blocks[0].reflow_text);
    }
}

/// A line break typed before a space (Dokuman's Shift+Enter in front of " slowly"): the row after
/// it starts at the paragraph's left edge with that space, not a space to the left of the edge.
/// A letter then typed at that row's start stands at the edge, and the space after it.
#[test]
fn a_row_that_opens_with_a_space_after_a_line_break_starts_at_the_left_edge() {
    let mut doc = paragraph();
    let style = BlockStyle { push_below: true, list_item: true, ..Default::default() };
    let text = text_blocks(&doc, 0).unwrap()[0].reflow_text.clone();
    let at = text.find(" slowly").unwrap();
    rewrite_block(&mut doc, 0, 0, Some(&format!("{}\u{2028}{}", &text[..at], &text[at..])), &style).unwrap();
    // Times-Roman's space is a quarter of an em: 2.5 pt at this size.
    let (x, _) = word_at(&doc, "slowly");
    assert!((x - 74.5).abs() < 0.05, "after its space the word starts at {x}");

    // As Dokuman goes on: the paragraph's text as the page gives it back, a letter typed at the
    // start of the row.
    let text = text_blocks(&doc, 0).unwrap()[0].reflow_text.clone();
    let at = text.find(" slowly").unwrap();
    assert!(text[..at].ends_with("sets\n"), "{text:?}");
    rewrite_block(&mut doc, 0, 0, Some(&format!("{}X{}", &text[..at], &text[at..])), &style).unwrap();
    let (x, _) = word_at(&doc, "X slowly");
    assert!((x - 72.0).abs() < 0.05, "the letter typed at the row's start is at {x}");
    // Taken away again, with the space: the word is at the edge.
    let text = text_blocks(&doc, 0).unwrap()[0].reflow_text.clone();
    rewrite_block(&mut doc, 0, 0, Some(&text.replace("X slowly", "slowly")), &style).unwrap();
    let (x, _) = word_at(&doc, "slowly");
    assert!((x - 72.0).abs() < 0.05, "without its space the word starts at {x}");
}
