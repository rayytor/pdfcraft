//! A line end typed into a paragraph (Dokuman) lays out anew only the row it cuts and what follows:
//! the rows above it keep every letter where the source drew it, in the shows the source drew it
//! in, so that a reader that measures glyphs its own way (PDFium rounds a composite font's widths
//! down to whole units) draws them where it drew the source's.
use std::sync::Arc;

use pdfcraft_cos::Document;

use super::*;

pub(crate) fn page(content: &str) -> Document {
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R /F2 6 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman /Encoding /WinAnsiEncoding >>".into(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Symbol >>".into(),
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

const ROWS: [&str; 4] = [
    "The quick brown fox jumps over the lazy dog while",
    "the sun sets slowly behind the hills and then",
    "everybody goes home for a warm dinner with the",
    "family and the dog sleeps by the stove.",
];

/// A paragraph of four rows drawn as a browser draws one: each word, with the space after it, a
/// show of its own, moved to its place with a `Td`; the gaps between the words differ a little.
fn words_apart() -> String {
    let mut content = String::from("BT /F1 10 Tf ");
    for (r, row) in ROWS.iter().enumerate() {
        content.push_str(&format!("1 0 0 1 72 {} Tm ", 700 - 14 * r));
        let words: Vec<&str> = row.split(' ').collect();
        for (i, word) in words.iter().enumerate() {
            let shown = if i + 1 < words.len() { format!("{word} ") } else { (*word).to_string() };
            content.push_str(&format!("({shown}) Tj "));
            if i + 1 < words.len() {
                // Wider than the word, by a gap that is not the font's space.
                content.push_str(&format!("{:.4} 0 Td ", word.len() as f64 * 5.6 + 3.1 + (i % 3) as f64 * 0.37));
            }
        }
    }
    content.push_str("ET");
    content
}

/// Each source row's letters, where they start.
fn row_places(doc: &Document) -> Vec<Vec<(char, f64, f64)>> {
    let lines = text_lines(doc, 0).unwrap();
    let blocks = text_blocks(doc, 0).unwrap();
    blocks[0]
        .rows
        .iter()
        .map(|row| {
            row.iter()
                .filter_map(|i| lines.get(*i))
                .flat_map(|l| l.text.chars().zip(l.char_x.iter().copied()).map(move |(c, x)| (c, x, l.baseline()[1])))
                .filter(|(c, ..)| !c.is_whitespace())
                .collect()
        })
        .collect()
}

/// How many shows draw the page's first paragraph's row `row`.
fn shows(doc: &Document, row: usize) -> usize {
    let lines = text_lines(doc, 0).unwrap();
    let blocks = text_blocks(doc, 0).unwrap();
    blocks[0].rows[row].iter().map(|i| lines[*i].runs().count()).sum()
}

fn typed() -> BlockStyle {
    BlockStyle { paragraphs: true, push_below: true, list_item: true, ..Default::default() }
}

#[test]
fn a_line_end_typed_in_a_row_leaves_the_rows_above_it_as_they_were() {
    let mut doc = page(&words_apart());
    let before = row_places(&doc);
    assert_eq!(before.len(), 4, "{:?}", text_blocks(&doc, 0).unwrap()[0].editor_text);
    let text = text_blocks(&doc, 0).unwrap()[0].reflow_text.clone();
    let at = text.find("for a warm").unwrap();
    let split = format!("{}\n{}", &text[..at], &text[at..]);
    rewrite_block(&mut doc, 0, 0, Some(&split), &typed()).unwrap();
    let after = row_places(&doc);
    for row in 0..2 {
        assert_eq!(before[row].len(), after[row].len(), "row {row}");
        for ((c, x, y), (d, u, v)) in before[row].iter().zip(&after[row]) {
            assert_eq!(c, d);
            assert!((x - u).abs() < 1e-4 && (y - v).abs() < 1e-4, "row {row}: {c:?} was at {x}, {y}, is at {u}, {v}");
        }
        // Each word is still a show of its own, moved to its place: not one show whose glyph
        // widths place the words after the first.
        assert_eq!(shows(&doc, row), ROWS[row].split(' ').count(), "row {row}");
    }
}

#[test]
fn a_line_end_typed_at_the_end_then_taken_away_gives_the_rows_back() {
    let mut doc = page(&words_apart());
    let before = row_places(&doc);
    let text = text_blocks(&doc, 0).unwrap()[0].reflow_text.clone();
    rewrite_block(&mut doc, 0, 0, Some(&format!("{text}\n")), &typed()).unwrap();
    // The empty row is taken away again, the room it had kept with it (Dokuman's Backspace).
    let style = BlockStyle { blank_hang: Some(false), blank_gap: Some(3.0), rows_made: 1, ..typed() };
    rewrite_block(&mut doc, 0, 0, Some(&format!("{text}\n")), &style).unwrap();
    rewrite_block(&mut doc, 0, 0, Some(&text), &typed()).unwrap();
    let after = row_places(&doc);
    assert_eq!(before.len(), after.len());
    for (row, (was, now)) in before.iter().zip(&after).enumerate() {
        assert_eq!(was.len(), now.len(), "row {row}");
        for ((c, x, y), (_, u, v)) in was.iter().zip(now) {
            assert!((x - u).abs() < 1e-4 && (y - v).abs() < 1e-4, "row {row}: {c:?} was at {x}, {y}, is at {u}, {v}");
        }
    }
}

/// A list item whose bullet is a show of its own, its text a little to the right with no space
/// glyph between them (pdfTeX): a line end typed at its end keeps the item's first row as it was.
#[test]
fn a_bullet_row_keeps_its_letters_when_a_line_end_is_typed_after_the_item() {
    let content = "BT /F1 8 Tf 1 0 0 1 59.23 600.9 Tm (\\225) Tj ET \
BT /F1 9 Tf 1 0 0 1 66.95 600 Tm [(W)80(e)-264(validate)-263(our)-264(tracing)-264(techniques)-263(in)-264(an)-264(implementation)-263(based)]TJ \
0 -11.3 Td [(on)-250(the)-250(SpiderMonkey)-250(JavaScript)-250(interpreter,)-250(achieving)]TJ \
0 -11.3 Td [(speedups)-250(on)-250(many)-250(programs.)]TJ ET";
    let mut doc = page(content);
    let blocks = text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "{:?}", blocks.iter().map(|b| &b.editor_text).collect::<Vec<_>>());
    let before = row_places(&doc);
    let text = blocks[0].reflow_text.clone();
    assert!(text.starts_with("\u{2022} We"), "{text:?}");
    rewrite_block(&mut doc, 0, 0, Some(&format!("{text}\n\u{2022} ")), &typed()).unwrap();
    let after = row_places(&doc);
    for (row, (was, now)) in before.iter().zip(&after).enumerate() {
        assert_eq!(was.len(), now.len(), "row {row}");
        for ((c, x, y), (_, u, v)) in was.iter().zip(now) {
            assert!((x - u).abs() < 1e-4 && (y - v).abs() < 1e-4, "row {row}: {c:?} was at {x}, {y}, is at {u}, {v}");
        }
    }
}

/// A justified paragraph as a word processor draws one: each row one show, its spaces widened with
/// `Tw`, the rows not all the same distance apart. A space typed in its last row (Dokuman) leaves
/// the rows above it as they were: every letter in its place, every row on its baseline.
#[test]
fn a_space_typed_in_a_row_leaves_the_rows_above_it_as_they_were() {
    let mut content = String::from("BT /F1 10 Tf ");
    for (row, (y, tw)) in ROWS.iter().zip([(700.0, 0.4), (686.0, 0.7), (672.5, 0.2), (658.0, 0.0)]) {
        content.push_str(&format!("{tw} Tw 1 0 0 1 72 {y} Tm ({row}) Tj "));
    }
    content.push_str("ET");
    let mut doc = page(&content);
    let before = row_places(&doc);
    assert_eq!(before.len(), 4, "{:?}", text_blocks(&doc, 0).unwrap()[0].editor_text);
    let text = text_blocks(&doc, 0).unwrap()[0].reflow_text.clone();
    let at = text.find(" sleeps").unwrap();
    let spaced = format!("{} {}", &text[..at], &text[at..]);
    let style = BlockStyle { push_below: true, list_item: true, ..Default::default() };
    rewrite_block(&mut doc, 0, 0, Some(&spaced), &style).unwrap();
    let after = row_places(&doc);
    assert_eq!(after.len(), 4);
    for row in 0..3 {
        assert_eq!(before[row].len(), after[row].len(), "row {row}");
        for ((c, x, y), (d, u, v)) in before[row].iter().zip(&after[row]) {
            assert_eq!(c, d);
            assert!((x - u).abs() < 1e-4 && (y - v).abs() < 1e-4, "row {row}: {c:?} was at {x}, {y}, is at {u}, {v}");
        }
    }
    // The row typed in stays on its baseline too.
    assert!((before[3][0].2 - after[3][0].2).abs() < 1e-4, "{} {}", before[3][0].2, after[3][0].2);
}

/// A line end taken away inside a paragraph (Backspace at the start of its second line, Dokuman):
/// the line after it goes on in the row it ended, as far as there is room. It stayed on a row of
/// its own: the text without the line end was the one the paragraph's rows read as already, a
/// short row's end being read as a line wrap, and the rows were kept as the source drew them.
#[test]
fn a_line_end_taken_away_joins_the_next_line_onto_its_row() {
    let mut doc = page(
        "BT /F1 10 Tf 12 TL 1 0 0 1 72 700 Tm (Write True or False for the) Tj T* (statements below.) Tj T* \
         (All students learn best in the same way.) Tj ET",
    );
    let blocks = text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "one paragraph: {:?}", blocks.iter().map(|b| &b.text).collect::<Vec<_>>());
    let source = blocks[0].reflow_text.clone();
    assert!(source.contains("below.\nAll"), "the short row ends a line: {source:?}");
    let joined = source.replace("below.\nAll", "below.All");
    rewrite_block(&mut doc, 0, 0, Some(&joined), &typed()).unwrap();
    let lines: Vec<String> = text_lines(&doc, 0).unwrap().into_iter().map(|l| l.text).collect();
    assert!(lines.iter().any(|l| l.contains("below.All")), "the next line goes on in the row: {lines:?}");
}

/// The line joined onto the row above (as in the test before) came from a row set further down
/// than the paragraph's own step (a list item under the line asking for the list, Dokuman): the
/// row it wraps onto is set at the paragraph's step, not where that farther row was. All in one
/// text object: in one of its own the farther row is a paragraph of its own.
#[test]
fn the_row_a_joined_line_wraps_onto_takes_the_paragraphs_step() {
    let mut doc = page(
        "BT /F1 10 Tf 12 TL 1 0 0 1 72 700 Tm (Write True or False for the) Tj T* (statements below.) Tj \
         1 0 0 1 72 670.5 Tm (All students learn best in the same way, as the book says.) Tj ET",
    );
    let blocks = text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "one paragraph: {:?}", blocks.iter().map(|b| &b.text).collect::<Vec<_>>());
    let joined = blocks[0].reflow_text.replace("below.\nAll", "below.All");
    rewrite_block(&mut doc, 0, 0, Some(&joined), &typed()).unwrap();
    let lines = text_lines(&doc, 0).unwrap();
    let baselines: Vec<f64> = lines.iter().filter(|l| !l.text.trim().is_empty()).map(|l| l.baseline()[1]).collect();
    assert!(baselines.len() >= 3, "the joined text wraps: {:?}", lines.iter().map(|l| &l.text).collect::<Vec<_>>());
    for pair in baselines.windows(2) {
        assert!((pair[0] - pair[1] - 12.0).abs() < 0.1, "rows 12 points apart: {baselines:?}");
    }
}
