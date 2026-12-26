//! Empty rows that Dokuman typed (a line end pressed on an empty row) are rows of the paragraph
//! above them when the page is read again: its text ends with their line ends, so the caret can
//! stop on them, text typed on one goes there, and taking one away closes the gap.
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

const SRC: &str = "BT /F1 12 Tf 14.4 TL 1 0 0 1 72 700 Tm (Alpha) Tj ET";

fn typed() -> BlockStyle {
    BlockStyle { push_below: true, paragraphs: true, list_item: true, ..Default::default() }
}

fn texts(doc: &Document) -> Vec<String> {
    text::text_blocks(doc, 0).unwrap().iter().map(|b| b.editor_text.clone()).collect()
}

fn baseline(doc: &Document, word: &str) -> f64 {
    text::text_lines(doc, 0).unwrap().iter().find(|l| l.text == word).unwrap().origin_baseline()
}

/// "Alpha", an empty row, "Third", written and read again.
fn written() -> Document {
    let mut doc = page(SRC);
    text::rewrite_block(&mut doc, 0, 0, Some("Alpha\n\nThird"), &typed()).unwrap();
    doc
}

#[test]
fn an_empty_row_between_two_paragraphs_is_read_back_as_the_end_of_the_first() {
    let doc = written();
    assert_eq!(texts(&doc), ["Alpha\n", "Third"]);
    let step = baseline(&doc, "Alpha") - baseline(&doc, "Third");
    assert!(step > 2.0 * 14.4 - 0.1, "the empty row has its room: {step}");
    // Two empty rows, and a page that never had any.
    let mut two = page(SRC);
    text::rewrite_block(&mut two, 0, 0, Some("Alpha\n\n\nThird"), &typed()).unwrap();
    assert_eq!(texts(&two), ["Alpha\n\n", "Third"]);
    let plain = page("BT /F1 12 Tf 14.4 TL 1 0 0 1 72 700 Tm (Alpha) Tj ET BT /F1 12 Tf 14.4 TL 1 0 0 1 72 650 Tm (Third) Tj ET");
    assert_eq!(texts(&plain), ["Alpha", "Third"], "gaps of an ordinary page are not empty rows");
}

#[test]
fn text_typed_on_the_empty_row_goes_there() {
    let mut doc = written();
    let third = baseline(&doc, "Third");
    text::rewrite_block(&mut doc, 0, 0, Some("Alpha\nMID"), &BlockStyle { push_below: true, ..Default::default() }).unwrap();
    assert_eq!(texts(&doc), ["Alpha\nMID", "Third"]);
    assert!((baseline(&doc, "Third") - third).abs() < 0.05, "the row was there: {} vs {third}", baseline(&doc, "Third"));
    let lines = text::text_lines(&doc, 0).unwrap();
    assert!(lines.iter().find(|l| l.text == "MID").unwrap().origin_baseline() < baseline(&doc, "Alpha"));
}

#[test]
fn taking_the_empty_row_away_pulls_the_next_paragraph_up_by_one_row() {
    let mut doc = written();
    let third = baseline(&doc, "Third");
    text::rewrite_block(&mut doc, 0, 0, Some("Alpha"), &BlockStyle { push_below: true, ..Default::default() }).unwrap();
    assert_eq!(texts(&doc), ["Alpha", "Third"]);
    let moved = baseline(&doc, "Third") - third;
    assert!((moved - 14.4).abs() < 1.0, "pulled up by {moved}");
    // And back: an empty row typed again.
    text::rewrite_block(&mut doc, 0, 0, Some("Alpha\n"), &BlockStyle { push_below: true, ..Default::default() }).unwrap();
    assert_eq!(texts(&doc), ["Alpha\n", "Third"]);
    assert!((baseline(&doc, "Third") - third).abs() < 1.0);
}

#[test]
fn an_empty_row_at_the_end_of_the_last_paragraph_is_kept() {
    let mut doc = page(SRC);
    text::rewrite_block(&mut doc, 0, 0, Some("Alpha\n"), &typed()).unwrap();
    assert_eq!(texts(&doc), ["Alpha\n"]);
}

#[test]
fn the_paragraph_below_joined_onto_one_that_ends_with_an_empty_row() {
    let mut doc = written();
    let style = BlockStyle { push_below: true, ..Default::default() };
    text::rewrite_block(&mut doc, 0, 1, Some(""), &style).unwrap();
    assert_eq!(texts(&doc), ["Alpha\n"]);
    text::rewrite_block(&mut doc, 0, 0, Some("Alpha\nThird"), &style).unwrap();
    assert_eq!(texts(&doc), ["Alpha\nThird"]);
}

/// A paragraph of several rows that ends with an empty row, and the paragraph below joined onto
/// it (Backspace in Dokuman): it keeps its rows, wrapped where the source wrapped.
#[test]
fn a_wrapped_paragraph_that_ends_with_an_empty_row_keeps_its_wraps_when_edited() {
    let row = "Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt ut labore et";
    let src = format!(
        "BT /F1 12 Tf 14.4 TL 1 0 0 1 72 700 Tm ({row}) Tj T* ({row}) Tj T* (the last row.) Tj ET \
         BT /F1 12 Tf 14.4 TL 1 0 0 1 72 642 Tm (Next paragraph.) Tj ET"
    );
    let mut doc = page(&src);
    let first = text::text_blocks(&doc, 0).unwrap()[0].clone();
    assert_eq!(first.rows.len(), 3);
    let typed = BlockStyle { push_below: true, paragraphs: true, ..Default::default() };
    text::rewrite_block(&mut doc, 0, 0, Some(&format!("{}\n", first.reflow_text)), &typed).unwrap();
    let ended = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(ended.len(), 2, "{:?}", ended.iter().map(|b| &b.editor_text).collect::<Vec<_>>());
    assert!(ended[0].editor_text.ends_with('\n'));
    let style = BlockStyle { push_below: true, ..Default::default() };
    text::rewrite_block(&mut doc, 0, 1, Some(""), &style).unwrap();
    let joined = format!("{}\nNext paragraph.", ended[0].reflow_text.trim_end());
    text::rewrite_block(&mut doc, 0, 0, Some(&joined), &style).unwrap();
    let after = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(after.len(), 1);
    assert!(after[0].rect[2] <= first.rect[2] + 1.0, "wrapped as before: {:?} against {:?}", after[0].rect, first.rect);
    assert!(after[0].rows.len() >= 4, "{} rows", after[0].rows.len());
}

fn hangs(doc: &Document) -> Vec<bool> {
    text::text_blocks(doc, 0).unwrap().iter().map(|b| b.blank_hang).collect()
}

/// An empty row can hang: the row an item's bullet was taken from, which its text is typed in line
/// with the other items' text on. The page remembers it, a step that says nothing about it keeps
/// it, and one that says so takes it away without moving anything.
#[test]
fn an_empty_row_that_hangs_is_read_back_as_hanging_until_it_is_told_not_to() {
    let mut doc = written();
    let third = baseline(&doc, "Third");
    assert_eq!(hangs(&doc), [false, false]);
    let push = BlockStyle { push_below: true, ..Default::default() };
    // Only the hang changes: the text is the same, and nothing moves.
    let hung = BlockStyle { blank_hang: Some(true), ..push.clone() };
    text::rewrite_block(&mut doc, 0, 0, Some("Alpha\n"), &hung).unwrap();
    assert_eq!(texts(&doc), ["Alpha\n", "Third"]);
    assert_eq!(hangs(&doc), [true, false]);
    assert!((baseline(&doc, "Third") - third).abs() < 0.05);
    // A step that says nothing keeps it, however it is written again.
    text::rewrite_block(&mut doc, 0, 0, Some("Alpha\n"), &push).unwrap();
    assert_eq!(hangs(&doc), [true, false]);
    let unhung = BlockStyle { blank_hang: Some(false), ..push.clone() };
    text::rewrite_block(&mut doc, 0, 0, Some("Alpha\n"), &unhung).unwrap();
    assert_eq!(texts(&doc), ["Alpha\n", "Third"]);
    assert_eq!(hangs(&doc), [false, false]);
    assert!((baseline(&doc, "Third") - third).abs() < 0.05);
    // An empty row made hanging at once, and text typed on it: nothing hangs any more.
    text::rewrite_block(&mut doc, 0, 0, Some("Alpha"), &push).unwrap();
    text::rewrite_block(&mut doc, 0, 0, Some("Alpha\n"), &hung).unwrap();
    assert_eq!(hangs(&doc), [true, false]);
    text::rewrite_block(&mut doc, 0, 0, Some("Alpha\nMID"), &hung).unwrap();
    assert_eq!(hangs(&doc), [false, false]);
}

/// Several empty rows: only the last one hangs, and the rows stay as many as they were.
#[test]
fn only_the_last_of_several_empty_rows_hangs() {
    let mut doc = page(SRC);
    let hung = BlockStyle { blank_hang: Some(true), ..typed() };
    text::rewrite_block(&mut doc, 0, 0, Some("Alpha\n\n"), &hung).unwrap();
    assert_eq!(texts(&doc), ["Alpha\n\n"]);
    assert_eq!(hangs(&doc), [true]);
    text::rewrite_block(&mut doc, 0, 0, Some("Alpha\n"), &BlockStyle { push_below: true, ..Default::default() }).unwrap();
    assert_eq!(texts(&doc), ["Alpha\n"]);
}

/// Lines typed as paragraphs of their own, the last followed by an empty row that hangs: the row
/// belongs to the last paragraph.
#[test]
fn an_empty_row_that_hangs_after_typed_paragraphs_belongs_to_the_last_one() {
    let mut doc = page(SRC);
    let hung = BlockStyle { blank_hang: Some(true), ..typed() };
    text::rewrite_block(&mut doc, 0, 0, Some("• One\n• Two\n"), &hung).unwrap();
    assert_eq!(texts(&doc), ["• One", "• Two\n"]);
    assert_eq!(hangs(&doc), [false, true]);
}

/// The room an item had before it is kept by the empty row that takes its place (`blank_gap`):
/// the row is read back with it, it stays through the row's hang being taken away, and taking
/// the row away gives back the row and its whole height: the page moves up by that, not by a
/// row's step.
#[test]
fn an_empty_row_keeps_its_room_and_gives_it_back_with_the_row() {
    let push = BlockStyle { push_below: true, ..Default::default() };
    let up_by_taking_away = |gap: Option<f64>| {
        let mut doc = written();
        let kept = BlockStyle { blank_hang: Some(true), blank_gap: gap, rows_made: 1, ..push.clone() };
        text::rewrite_block(&mut doc, 0, 0, Some("Alpha\n"), &kept).unwrap();
        let with_row = baseline(&doc, "Third");
        let blocks = text::text_blocks(&doc, 0).unwrap();
        assert!((blocks[0].blank_gap - gap.unwrap_or(0.0)).abs() < 1e-6, "{}", blocks[0].blank_gap);
        // The hang taken away keeps the room and moves nothing.
        let unhung = BlockStyle { blank_hang: Some(false), ..push.clone() };
        text::rewrite_block(&mut doc, 0, 0, Some("Alpha\n"), &unhung).unwrap();
        assert!((text::text_blocks(&doc, 0).unwrap()[0].blank_gap - gap.unwrap_or(0.0)).abs() < 1e-6);
        assert!((baseline(&doc, "Third") - with_row).abs() < 0.05);
        text::rewrite_block(&mut doc, 0, 0, Some("Alpha"), &push).unwrap();
        assert_eq!(text::text_blocks(&doc, 0).unwrap()[0].blank_gap, 0.0);
        (with_row - baseline(&doc, "Third")).abs()
    };
    let plain = up_by_taking_away(None);
    let with_room = up_by_taking_away(Some(25.0));
    assert!(plain < 24.0, "{plain}");
    assert!((with_room - 25.0).abs() < 0.05, "{with_room} against {plain}");
}

/// Enter pressed again and again with the caret before a paragraph's first letter (Dokuman: Enter in
/// the middle of a paragraph splits it and leaves the caret at the start of the second part, and
/// each further Enter is typed there, a step of its own): each makes one empty row, which the
/// page reads back as an empty row of the paragraph above, as a word processor's empty
/// paragraphs are, and moves what is below by one row. Written as room above the paragraph that
/// the page read back as nothing, each Enter made all of the rows again: ten Enters moved the text
/// below fifty rows down, under the page's foot, and it was lost.
#[test]
fn line_ends_typed_before_a_paragraphs_first_letter_are_empty_rows_of_the_paragraph_above() {
    let mut doc = page("BT /F1 12 Tf 14.4 TL 1 0 0 1 72 700 Tm (Alpha Beta) Tj ET BT /F1 12 Tf 14.4 TL 1 0 0 1 72 671.2 Tm (Gamma) Tj ET");
    text::rewrite_block(&mut doc, 0, 0, Some("Alpha\nBeta"), &typed()).unwrap();
    assert_eq!(texts(&doc), ["Alpha", "Beta", "Gamma"]);
    let mut steps = Vec::new();
    for n in 1..=3 {
        let (beta, gamma) = (baseline(&doc, "Beta"), baseline(&doc, "Gamma"));
        // The line ends sent with the steps before have their rows (`lead_made`).
        let style = BlockStyle { lead_made: n - 1, ..typed() };
        text::rewrite_block(&mut doc, 0, 1, Some(&format!("{}Beta", "\n".repeat(n))), &style).unwrap();
        assert_eq!(texts(&doc), [format!("Alpha{}", "\n".repeat(n)), "Beta".into(), "Gamma".into()]);
        let step = beta - baseline(&doc, "Beta");
        assert!((step - (gamma - baseline(&doc, "Gamma"))).abs() < 0.05, "what is below moves with it");
        steps.push(step);
    }
    assert!(steps[0] > 10.0 && steps.iter().all(|s| (s - steps[0]).abs() < 0.05), "one row each: {steps:?}");
    // A letter typed there afterwards moves nothing.
    let gamma = baseline(&doc, "Gamma");
    let style = BlockStyle { lead_made: 3, ..typed() };
    text::rewrite_block(&mut doc, 0, 1, Some("\n\n\nXBeta"), &style).unwrap();
    assert_eq!(texts(&doc), ["Alpha\n\n\n", "XBeta", "Gamma"]);
    assert!((baseline(&doc, "Gamma") - gamma).abs() < 0.05);
    // A line end taken away again (Backspace) takes its row away.
    text::rewrite_block(&mut doc, 0, 1, Some("\n\nXBeta"), &style).unwrap();
    assert_eq!(texts(&doc), ["Alpha\n\n", "XBeta", "Gamma"]);
    assert!((baseline(&doc, "Gamma") - gamma - steps[0]).abs() < 0.05, "up by one row");
}

/// A paragraph of two rows 20 points apart, set in 10 points (its box, 29 points high, is 14.5 a
/// row), and one under it 30 points below its last row.
const SPACED: &str = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (Alpha) Tj 1 0 0 1 72 680 Tm (Beta) Tj ET BT /F1 10 Tf 1 0 0 1 72 650 Tm (Gamma) Tj ET";

/// Enter pressed again and again at the end of a paragraph, each a step of its own (Dokuman):
/// each makes one empty row of the paragraph's own step, and what is below moves down by that
/// step every time. The empty rows the paragraph already had were counted with its box's height
/// shared out among its rows, less than the step: the gap under it seemed to grow with each Enter,
/// and once it was more than two rows, each Enter gave up that "wide gap" and moved what is below
/// by less than its row. The empty rows ran into the text under them (the Berkshire letter: 200
/// Enters, then the page flow took that text for part of the paragraph and lost it).
#[test]
fn enter_pressed_again_and_again_at_a_paragraphs_end_moves_what_is_below_one_step_each_time() {
    let mut doc = page(SPACED);
    let text = texts(&doc)[0].clone();
    let gamma = baseline(&doc, "Gamma");
    for k in 1..=10 {
        let style = BlockStyle { rows_made: k - 1, ..typed() };
        text::rewrite_block(&mut doc, 0, 0, Some(&format!("{}{}", text.trim_end(), "\n".repeat(k))), &style).unwrap();
        let moved = gamma - baseline(&doc, "Gamma");
        assert!((moved - 20.0 * k as f64).abs() < 0.05, "Enter {k}: what is below moved {moved}");
    }
}

/// A word typed on the last of the empty rows Enter made goes on that row: the empty rows keep
/// the step Enter gave them, and only the word's own row is set apart from them by the page's gap
/// between paragraphs (10 points here), as after a single Enter. The empty rows were set that gap
/// apart too, 30 points instead of 20: after 200 Enters in the Berkshire letter the word and all
/// below it went 2 400 points lower than the caret, under where the page flow looks for the
/// page's text, and were lost.
#[test]
fn a_word_typed_after_empty_rows_stands_on_the_row_the_caret_is_on() {
    let mut doc = page(SPACED);
    let text = texts(&doc)[0].clone();
    for k in 1..=5 {
        let style = BlockStyle { rows_made: k - 1, ..typed() };
        text::rewrite_block(&mut doc, 0, 0, Some(&format!("{}{}", text.trim_end(), "\n".repeat(k))), &style).unwrap();
    }
    let gamma = baseline(&doc, "Gamma");
    let style = BlockStyle { rows_made: 5, ..typed() };
    text::rewrite_block(&mut doc, 0, 0, Some(&format!("{}{}Delta", text.trim_end(), "\n".repeat(5))), &style).unwrap();
    let below = baseline(&doc, "Beta") - baseline(&doc, "Delta");
    assert!((below - (5.0 * 20.0 + 10.0)).abs() < 0.05, "five steps and the gap: {below}");
    // What is below moved by the gap only, and stays as far under the word as it was under the
    // paragraph.
    assert!((gamma - baseline(&doc, "Gamma") - 10.0).abs() < 0.05);
    assert!((baseline(&doc, "Delta") - baseline(&doc, "Gamma") - 30.0).abs() < 0.05);
}

/// A row Dokuman typed, one step over a heading, and marked as a paragraph of its own (`/P`).
const OVER_A_HEADING: &str = "/P BMC BT /F1 12 Tf 14.4 TL 1 0 0 1 72 700 Tm (Upper) Tj ET EMC \
    /P BMC BT /F1 12 Tf 14.4 TL 1 0 0 1 72 660 Tm (Beta) Tj ET EMC BT /F1 12 Tf 1 0 0 1 72 640 Tm (Heading) Tj ET";

/// A paragraph of one row written again keeps the marker that says it is a paragraph of its own.
/// Without it, it read as one paragraph with the heading a row under it; the window then sent the
/// next letter for that paragraph with only its own text, and the heading was gone from the page.
#[test]
fn a_row_written_again_over_a_heading_stays_a_paragraph_of_its_own() {
    let mut doc = page(OVER_A_HEADING);
    assert_eq!(texts(&doc), ["Upper", "Beta", "Heading"]);
    for word in ["Beta.", "Beta.x"] {
        text::rewrite_block(&mut doc, 0, 1, Some(word), &typed()).unwrap();
        assert_eq!(texts(&doc), ["Upper", word, "Heading"]);
    }
}

/// The same row with Enter pressed before its first letter, each a step of its own: its own text is as
/// it was, so it is moved and not written again, and the heading stays through all of them.
#[test]
fn line_ends_typed_before_a_row_over_a_heading_leave_both_as_they_are() {
    let mut doc = page(OVER_A_HEADING);
    let gap = baseline(&doc, "Beta") - baseline(&doc, "Heading");
    for n in 1..=5 {
        let style = BlockStyle { lead_made: n - 1, ..typed() };
        text::rewrite_block(&mut doc, 0, 1, Some(&format!("{}Beta", "\n".repeat(n))), &style).unwrap();
        assert_eq!(texts(&doc), [format!("Upper{}", "\n".repeat(n)), "Beta".into(), "Heading".into()], "Enter {n}");
        assert!((baseline(&doc, "Beta") - baseline(&doc, "Heading") - gap).abs() < 0.05);
    }
}
