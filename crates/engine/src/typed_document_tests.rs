//! A document written from a blank page, as a word processor's user types it (Dokuman sends these
//! edits): paragraphs typed one after another, formatted while they are typed.

use crate::{BlockStyle, DocId, Edit, FontFamily, RangeStyle, Session, TextAlign};

const A4: [f64; 2] = [595.28, 841.89];
const MARGIN: f64 = 72.0;
const WIDTH: f64 = A4[0] - 2.0 * MARGIN;

/// A blank A4 page with the first paragraph typed on it in 12 pt Helvetica.
fn new_document(text: &str) -> (Session, DocId) {
    let mut s = Session::default();
    let blank = s.create_blank(A4[0], A4[1], 1).unwrap();
    let id = s.open("new.pdf", None, blank, None).unwrap();
    s.apply(id, Edit::SetPageMargins { pages: vec![0], margins: [MARGIN; 4] }).unwrap();
    s.apply(
        id,
        Edit::CreateTextBlock {
            page: 0,
            rect: [MARGIN, MARGIN, A4[0] - MARGIN, A4[1] - MARGIN],
            text: text.into(),
            style: BlockStyle {
                family: Some((FontFamily::Helvetica, false, false)),
                size: Some(12.0),
                width: Some(WIDTH),
                push_below: true,
                list_item: true,
                ..Default::default()
            },
        },
    )
    .unwrap();
    (s, id)
}

/// What the window sends for text typed into paragraph `block`.
fn typed(s: &mut Session, id: DocId, block: usize, text: &str, style: BlockStyle) {
    let style = BlockStyle { width: Some(WIDTH), push_below: true, list_item: true, paragraphs: text.contains('\n'), ..style };
    s.apply(id, Edit::EditTextBlock { page: 0, block, text: text.into(), style }).unwrap_or_else(|e| panic!("{text:?}: {e}"));
}

/// The right ends of the rows of paragraph `block`, top down.
fn row_ends(s: &Session, id: DocId, block: usize) -> Vec<f64> {
    let doc = s.get(id).unwrap();
    let lines = doc.text_lines(0);
    let blocks = doc.text_blocks(0);
    blocks[block].rows.iter().map(|row| row.iter().map(|i| lines[*i].rect[2]).fold(f64::MIN, f64::max)).collect()
}

const REPORT: &str = "The quarterly report covers the work of the team over the last three months, with the results of each project and the plans for the next quarter.";

/// Justify, then Enter at the end and a second paragraph: each step is applied, and the first
/// paragraph's rows but its last reach the right margin.
#[test]
fn a_justified_paragraph_takes_a_line_end_and_the_paragraph_typed_after_it() {
    let (mut s, id) = new_document(REPORT);
    let justify = || BlockStyle { align: Some(TextAlign::Justify), ..Default::default() };
    typed(&mut s, id, 0, REPORT, justify());
    typed(&mut s, id, 0, &format!("{REPORT}\n"), justify());
    typed(&mut s, id, 0, &format!("{REPORT}\nSecond paragraph"), BlockStyle { rows_made: 1, ..justify() });
    let doc = s.get(id).unwrap();
    let texts: Vec<String> = doc.text_blocks(0).iter().map(|b| b.text.clone()).collect();
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(texts[1].contains("Second paragraph"), "{texts:?}");
    let ends = row_ends(&s, id, 0);
    assert!(ends.len() >= 2, "{ends:?}");
    let right = A4[0] - MARGIN;
    assert!(ends[..ends.len() - 1].iter().all(|e| (e - right).abs() < 1.0), "rows end at {ends:?}, the margin is at {right}");
}

/// A paragraph with a bold phrase in it is justified too (it was refused: "justification of
/// mixed-style existing paragraphs is not supported").
#[test]
fn a_paragraph_with_a_bold_phrase_is_justified() {
    let (mut s, id) = new_document(REPORT);
    typed(
        &mut s,
        id,
        0,
        REPORT,
        BlockStyle { ranges: vec![RangeStyle { range: 4..13, bold: Some(true), ..Default::default() }], ..Default::default() },
    );
    let before = row_ends(&s, id, 0);
    typed(&mut s, id, 0, REPORT, BlockStyle { align: Some(TextAlign::Justify), ..Default::default() });
    let ends = row_ends(&s, id, 0);
    let right = A4[0] - MARGIN;
    assert!(ends.len() >= 2, "{ends:?}");
    assert!(ends[..ends.len() - 1].iter().all(|e| (e - right).abs() < 1.0), "rows end at {ends:?} (before: {before:?}), the margin is at {right}");
    let doc = s.get(id).unwrap();
    assert!(doc.text_blocks(0)[0].text.starts_with("The quarterly report"), "{:?}", doc.text_blocks(0)[0].text);
}
