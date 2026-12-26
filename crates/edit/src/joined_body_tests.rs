//! Body text joined onto the heading over it (Dokuman: Backspace at the start of a paragraph)
//! keeps its own column, row step and alignment, and what lies under it moves by the rows really
//! lost. Laid out as the heading was, it took the heading's narrow centred box or its wide row
//! step and pushed the rest of a lesson book's page off its foot.
use std::sync::Arc;

use pdfcraft_cos::Document;

use super::*;
use text::{RangeStyle, TextBlock, rewrite_joined, text_blocks, text_lines};

fn page(content: &str) -> Document {
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R /F2 6 0 R >> /XObject << /Im 7 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>".into(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman /Encoding /WinAnsiEncoding >>".into(),
        "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 1 >>\nstream\nA\nendstream".into(),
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

/// A body of eight rows 12 points apart from (60, 700) down, some 330 points wide, and a line
/// under it at 590 and one at the foot of the page.
const BODY: &str = "BT /F2 10 Tf 12 TL 60 700 Td (The quick brown fox jumps over the lazy dog while the sun sets slowly behind the) Tj \
    T* (hills and everybody goes home for a warm dinner with the family of the old man) Tj \
    T* (and the dog sleeps by the stove all night until the first light of the morning comes) Tj \
    T* (through the window and the birds begin to sing their songs in the trees by the river) Tj \
    T* (where the children play in summer and skate in winter when the ice is thick enough) Tj \
    T* (to carry them all and the old man sits by the water with his pipe and tells stories) Tj \
    T* (of the sea and of ships that sailed to the far ends of the world and never came back) Tj \
    T* (to the harbour.) Tj ET \
    BT /F2 10 Tf 60 590 Td (Under the body.) Tj ET BT /F2 10 Tf 60 40 Td (Foot.) Tj ET ";

fn paragraph(doc: &Document, opens: &str) -> (usize, TextBlock) {
    let blocks = text_blocks(doc, 0).unwrap();
    let found = blocks.iter().enumerate().find(|(_, b)| b.reflow_text.starts_with(opens));
    found.map(|(i, b)| (i, b.clone())).unwrap_or_else(|| panic!("no paragraph {opens:?} in {:?}", blocks.iter().map(|b| &b.text).collect::<Vec<_>>()))
}

/// Joins the body onto the paragraph that opens with `head`, as Dokuman does: the body's letters
/// have a range that says how they look.
fn join(doc: &mut Document, head: &str) -> Result<(), EditError> {
    let ((kept, first), (gone, last)) = (paragraph(doc, head), paragraph(doc, "The quick"));
    let text = format!("{}{}", first.reflow_text, last.reflow_text);
    let own = RangeStyle { range: first.reflow_text.len()..text.len(), bold: Some(false), size: Some(last.size), ..Default::default() };
    let style = BlockStyle { push_below: true, ranges: vec![own], ..Default::default() };
    rewrite_joined(doc, 0, &[gone], kept, &text, &style).map(|edit| assert!(edit.is_some(), "joined as one change"))
}

/// Each row of a paragraph: where it starts and ends, and its baseline.
fn rows(doc: &Document, block: &TextBlock) -> Vec<[f64; 3]> {
    let lines = text_lines(doc, 0).unwrap();
    let row = |row: &Vec<usize>| {
        let own = || row.iter().map(|i| &lines[*i]).filter(|l| !l.text.trim().is_empty());
        let left = own().map(|l| l.visible_left()).fold(f64::MAX, f64::min);
        [left, own().map(|l| l.rect[2]).fold(f64::MIN, f64::max), own().next().unwrap().baseline()[1]]
    };
    block.rows.iter().map(row).collect()
}

/// The joined paragraph's rows start at the body's edge (the first at `start`), end within its
/// width and are its 12 points apart; what lay under the body is as far under the last of them.
fn set_as_the_body(doc: &Document, head: &str, start: f64) {
    let (_, joined) = paragraph(doc, head);
    assert!(joined.reflow_text.ends_with("to the harbour."), "one paragraph: {:?}", joined.reflow_text);
    let rows = rows(doc, &joined);
    assert!((8..=9).contains(&rows.len()), "{rows:?}");
    assert!((rows[0][0] - start).abs() < 0.5, "{rows:?}");
    assert!(rows[1..].iter().all(|r| (r[0] - 60.0).abs() < 0.5), "{rows:?}");
    // The body's widest row, with a word's room for the foot of a ragged edge.
    assert!(rows.iter().all(|r| r[1] < 400.0) && rows.iter().any(|r| r[1] > 340.0), "{rows:?}");
    assert!(rows[1..].windows(2).all(|r| (r[0][2] - r[1][2] - 12.0).abs() < 0.05), "{rows:?}");
    let under = self::rows(doc, &paragraph(doc, "Under the body.").1)[0][2];
    assert!((rows.last().unwrap()[2] - under - 26.0).abs() < 0.05, "as far under it as before: {under} {rows:?}");
    let foot = self::rows(doc, &paragraph(doc, "Foot.").1)[0][2];
    assert_eq!(foot, 40.0, "the foot of the page stays");
}

#[test]
fn a_body_joined_onto_a_centred_heading_keeps_its_column() {
    // "The Title", centred on the page over the body.
    let mut doc = page(&format!("BT /F1 10 Tf 278 720 Td (The Title) Tj ET {BODY}"));
    join(&mut doc, "The Title").unwrap();
    set_as_the_body(&doc, "The Title", 60.0);
}

#[test]
fn a_body_joined_onto_a_large_heading_keeps_its_row_step() {
    let mut doc = page(&format!("BT /F1 18 Tf 60 722 Td (A Title) Tj ET {BODY}"));
    join(&mut doc, "A Title").unwrap();
    set_as_the_body(&doc, "A Title", 60.0);
    // Its letters are the size they were.
    let lines = text_lines(&doc, 0).unwrap();
    let size = |word: &str| lines.iter().find(|l| l.text.contains(word)).unwrap().size;
    assert_eq!((size("Title"), size("harbour")), (18.0, 10.0));
}

#[test]
fn a_join_that_would_run_over_a_picture_is_refused() {
    // The picture stands right of the question, over the body.
    let picture = "q 200 0 0 60 220 715 cm /Im Do Q";
    let mut doc = page(&format!("BT /F1 9 Tf 60 740 Td (Is it a question?) Tj ET {picture} {BODY}"));
    let before = text_blocks(&doc, 0).unwrap();
    let error = join(&mut doc, "Is it").unwrap_err().to_string();
    assert!(error.contains("over a picture"), "{error}");
    assert_eq!(text_blocks(&doc, 0).unwrap(), before, "nothing changed");
}

#[test]
fn the_letters_in_a_picture_beside_the_text_stay_in_it() {
    // A figure right of the body, reaching from its middle to below it, with a word beside the
    // text and its letter at the foot.
    let figure = "q 150 0 0 120 396 560 cm /Im Do Q BT /F1 9 Tf 398 640 Td (Cell wall, nucleus) Tj ET BT /F1 9 Tf 470 570 Td (a) Tj ET";
    let mut doc = page(&format!("BT /F1 18 Tf 60 722 Td (A Title) Tj ET {figure} {BODY}"));
    join(&mut doc, "A Title").unwrap();
    assert_eq!(rows(&doc, &paragraph(&doc, "a").1)[0][2], 570.0);
}

/// Joined onto a paragraph of two rows, whose one full row does not tell that it is justified, a
/// justified one in the same column tells it: the full rows of the joined text end at its edge.
#[test]
fn two_rows_joined_with_a_justified_paragraph_are_justified() {
    // Set as a paper sets it: each word gap a kern of its own, no word spacing.
    let set = |rows: &[&str], top: f64| {
        let mut out = String::from("BT /F2 10 Tf ");
        for (i, row) in rows.iter().enumerate() {
            let words: Vec<&str> = row.split(' ').collect();
            let width: f64 = words.iter().map(|w| pdfcraft_fonts::Std14::TimesRoman.text_width(w, 10.0)).sum();
            let gap = if i + 1 < rows.len() { (340.0 - width) / (words.len() - 1) as f64 } else { 3.0 };
            let shown = words.join(&format!(") {:.2} (", -gap * 100.0));
            out.push_str(&format!("1 0 0 1 60 {} Tm [({shown})] TJ ", top - 12.0 * i as f64));
        }
        out + "ET "
    };
    let head = ["Ahead of the body there is a paragraph of two rows and its first row is just as full", "as those of the other."];
    let body = [
        "The quick brown fox jumps over the lazy dog while the sun sets slowly behind the",
        "hills and everybody goes home for a warm dinner with the family of the old man",
        "and the dog sleeps by the stove all night until the first light of the morning comes",
        "to the harbour.",
    ];
    let mut doc = page(&format!("{}{}", set(&head, 700.0), set(&body, 660.0)));
    join(&mut doc, "Ahead").unwrap();
    let (_, joined) = paragraph(&doc, "Ahead");
    let ends: Vec<f64> = rows(&doc, &joined).iter().map(|r| r[1]).collect();
    assert!(ends.len() >= 4, "{ends:?}");
    assert!(ends[..ends.len() - 1].iter().all(|e| (e - 400.0).abs() < 0.6), "{ends:?}");
}
