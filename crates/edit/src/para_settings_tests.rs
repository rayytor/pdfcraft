//! A numbered paragraph's settings (Dokuman, `text/settings.rs`): its alignment, edges and row step
//! are kept on the page, so an edit that leaves no row to read them from does not change them.

use super::in_column_tests::{EDGE, LEFT, justified, near, page, rows};
use super::*;
use crate::added::Align;
use text::ParagraphSettings;

/// Types `text` as the whole of paragraph `block`, with `style` besides.
fn set(doc: &mut Document, block: usize, text: &str, style: BlockStyle) {
    text::rewrite_block(doc, 0, block, Some(text), &BlockStyle { push_below: true, ids: true, ..style }).unwrap();
}

fn write(doc: &mut Document, block: usize, text: &str) {
    set(doc, block, text, BlockStyle::default());
}

fn whole(doc: &Document, block: usize) -> String {
    text::text_blocks(doc, 0).unwrap()[block].reflow_text.clone()
}

fn settings(doc: &Document, block: usize) -> ParagraphSettings {
    text::text_blocks(doc, 0).unwrap()[block].settings.expect("it carries its settings")
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.5
}

/// A ragged paragraph whose rows hang 15 points, 14 points apart, and a wider one far under it.
fn hanging() -> Document {
    page(&[
        (LEFT, "The quick brown fox jumps over a lazy dog and then", false),
        (LEFT + 15.0, "goes home for a warm dinner with all of them and", false),
        (LEFT + 15.0, "sleeps.", false),
    ])
}

/// Cut to three words and typed again, a paragraph has the rows it had.
fn comes_back(mut doc: Document, block: usize) {
    let (text, before) = (whole(&doc, block), rows(&doc, block));
    assert!(before.len() > 1, "{before:?}");
    let short: Vec<&str> = text.split(' ').take(3).collect();
    write(&mut doc, block, &short.join(" "));
    assert_eq!(rows(&doc, block).len(), 1);
    write(&mut doc, block, &text);
    let after = rows(&doc, block);
    assert!(near(&after, &before), "{after:?}\n{before:?}");
}

#[test]
fn a_justified_paragraph_with_an_indent_cut_to_a_few_words_comes_back_as_it_was() {
    let full = page(&[
        (LEFT + 24.0, "The quick brown fox jumps over a lazy dog and then the", true),
        (LEFT, "whole of the family goes home for a warm dinner that was", true),
        (LEFT, "cooked slowly by the youngest.", false),
    ]);
    comes_back(full, 0);
}

#[test]
fn a_paragraph_with_hanging_rows_cut_to_a_few_words_comes_back_as_it_was() {
    comes_back(hanging(), 0);
}

#[test]
fn a_justified_paragraph_of_one_row_still_reads_as_justified() {
    let mut doc = justified();
    write(&mut doc, 0, "The quick brown fox.");
    assert_eq!(text::block_alignment(&doc, 0, 0).unwrap(), Some(Align::Justify));
    let kept = settings(&doc, 0);
    assert!(close(kept.first, LEFT + 24.0) && close(kept.rest, LEFT) && close(kept.right, EDGE) && close(kept.step, 12.0), "{kept:?}");
}

#[test]
fn rows_typed_onto_a_lone_row_are_as_far_apart_as_the_paragraphs_were() {
    // 20 points apart, far more than the letters' size says.
    let apart =
        "BT /F1 11 Tf 72 700 Td (The first paragraph has a first row that reaches the margin) Tj 0 -20 Td (and a second row of some words.) Tj ET";
    let mut doc = text_page(apart);
    let steps = |doc: &Document| text::paragraph_rows(doc, 0, 0).unwrap().windows(2).map(|r| r[0][0] - r[1][0]).collect::<Vec<_>>();
    let text = whole(&doc, 0);
    assert!(close(steps(&doc)[0], 20.0));
    write(&mut doc, 0, "The first paragraph.");
    write(&mut doc, 0, &text);
    assert!(!steps(&doc).is_empty() && steps(&doc).iter().all(|s| close(*s, 20.0)), "{:?}", steps(&doc));
}

#[test]
fn a_centred_title_made_long_and_short_again_keeps_its_middle() {
    let title = "BT /F1 14 Tf 236 740 Td (A title over the page) Tj ET \
                 BT /F1 11 Tf 72 700 Td (The paragraph under it has a first row that reaches far to the right, to the margin there) Tj 0 -13 Td (and a second row.) Tj ET";
    let mut doc = text_page(title);
    let middle = |doc: &Document| text::paragraph_rows(doc, 0, 0).unwrap().iter().map(|r| (r[1] + r[2]) / 2.0).collect::<Vec<_>>();
    let at = middle(&doc)[0];
    write(&mut doc, 0, "A title over the page that goes on and on with many more words until it takes up two rows of the page or even three of them");
    assert_eq!(settings(&doc, 0).align, Align::Center);
    assert!(middle(&doc).len() > 1 && middle(&doc).iter().all(|m| (m - at).abs() < 1.5), "{:?} {at}", middle(&doc));
    write(&mut doc, 0, "A title");
    assert!(middle(&doc).len() == 1 && (middle(&doc)[0] - at).abs() < 1.5, "{:?} {at}", middle(&doc));
}

#[test]
fn settings_are_written_once_and_read_again_from_the_saved_file() {
    let mut doc = justified();
    write(&mut doc, 0, "The quick brown fox.");
    let saved = reopen(&doc);
    assert_eq!([settings(&saved, 0), settings(&saved, 1)], [settings(&doc, 0), settings(&doc, 1)]);
    assert_eq!(streams(&saved, 0).join("\n").matches("/Set").count(), 2, "one for each paragraph");
    assert_eq!(text::block_alignment(&saved, 0, 0).unwrap(), Some(Align::Justify));
    let once = streams(&doc, 0);
    text::ids::label_page(&mut doc, 0, None).unwrap();
    assert_eq!(streams(&doc, 0), once);
}

#[test]
fn an_edit_without_numbers_keeps_no_settings() {
    let mut doc = justified();
    text::rewrite_block(&mut doc, 0, 0, Some("The quick brown fox."), &BlockStyle { push_below: true, ..BlockStyle::default() }).unwrap();
    assert!(text::text_blocks(&doc, 0).unwrap().iter().all(|b| b.settings.is_none()));
    assert_eq!(text::block_alignment(&doc, 0, 0).unwrap(), None);
}

#[test]
fn what_an_edit_asks_for_becomes_the_setting() {
    let ask = |style: BlockStyle| {
        let mut doc = justified();
        let (text, was) = (whole(&doc, 0), text::paragraph_settings(&doc, 0, 0).unwrap().unwrap());
        set(&mut doc, 0, &text, style);
        (settings(&doc, 0), was, doc)
    };
    let (left, was, mut doc) = ask(BlockStyle { align: Some(Align::Left), ..BlockStyle::default() });
    assert_eq!(left.align, Align::Left);
    assert!(close(left.first, was.first) && close(left.rest, was.rest) && close(left.right, was.right) && close(left.step, was.step), "{left:?}");
    // Set to the left it stays so, also where its rows happen to reach the edge.
    write(&mut doc, 0, "The quick brown fox.");
    assert_eq!(settings(&doc, 0), left);

    let (centred, _, _) = ask(BlockStyle { align: Some(Align::Center), ..BlockStyle::default() });
    assert_eq!(centred.align, Align::Center);

    let (indented, was, _) = ask(BlockStyle { indent: Some(18.0), ..BlockStyle::default() });
    assert!(close(indented.first, was.first + 18.0) && close(indented.rest, was.rest + 18.0) && close(indented.right, was.right), "{indented:?}");
    assert_eq!(indented.align, Align::Justify);

    let (spaced, was, _) = ask(BlockStyle { line_spacing: Some(2.0), ..BlockStyle::default() });
    assert!(close(spaced.step, 20.0) && close(was.step, 12.0), "{spaced:?}");

    let (narrow, _, _) = ask(BlockStyle { width: Some(200.0), ..BlockStyle::default() });
    assert!(close(narrow.right - narrow.first.min(narrow.rest), 200.0), "{narrow:?}");
}

#[test]
fn a_line_spacing_asked_of_one_row_is_that_of_the_rows_typed_after_it() {
    let mut doc = justified();
    let text = whole(&doc, 0);
    write(&mut doc, 0, "The quick brown fox.");
    set(&mut doc, 0, "The quick brown fox.", BlockStyle { line_spacing: Some(2.0), ..BlockStyle::default() });
    write(&mut doc, 0, &text);
    let baselines: Vec<f64> = text::paragraph_rows(&doc, 0, 0).unwrap().iter().map(|r| r[0]).collect();
    assert!(baselines.len() > 1 && baselines.windows(2).all(|b| close(b[0] - b[1], 20.0)), "{baselines:?}");
}

#[test]
fn a_line_end_typed_in_a_paragraph_hands_its_settings_on() {
    let mut doc = justified();
    let was = text::paragraph_settings(&doc, 0, 0).unwrap().unwrap();
    let text = whole(&doc, 0).replacen(" and then", "\nand then", 1);
    set(&mut doc, 0, &text, BlockStyle { paragraphs: true, list_item: true, ..BlockStyle::default() });
    assert_eq!(text::text_blocks(&doc, 0).unwrap().len(), 3);
    for block in 0..2 {
        let now = settings(&doc, block);
        assert_eq!(now.align, Align::Justify);
        assert!(close(now.first, was.first) && close(now.rest, was.rest) && close(now.right, was.right) && close(now.step, was.step), "{now:?}");
    }
    // The first part is one row now: typed on, it is laid out as the paragraph was.
    write(&mut doc, 0, "The quick brown fox jumps over a lazy dog and then the whole of the family goes home for a warm dinner");
    let now = rows(&doc, 0);
    assert!(now.len() == 2 && close(now[0].1, EDGE) && close(now[1].0, LEFT), "{now:?}");
}

#[test]
fn a_paragraph_moved_across_takes_its_settings_along() {
    let mut doc = justified();
    write(&mut doc, 0, "The quick brown fox.");
    let was = settings(&doc, 0);
    set(&mut doc, 0, "The quick brown fox.", BlockStyle { offset: Some([40.0, 0.0]), ..BlockStyle::default() });
    let now = settings(&doc, 0);
    assert!(close(now.first, was.first + 40.0) && close(now.rest, was.rest + 40.0) && close(now.right, was.right + 40.0), "{now:?}");
}

#[test]
fn settings_that_make_no_sense_are_not_read() {
    for set in ["[9 72 72 372 12]", "[0 72 72 12]", "[0 372 372 72 12]", "[0 72 72 372 0]", "[0 72 /x 372 12]", "12"] {
        let content = format!("BT /F1 11 Tf 72 700 Td /PCPara <</ID 7 /Set {set}>> BDC EMC (The first row of a paragraph) Tj ET");
        let blocks = text::text_blocks(&text_page(&content), 0).unwrap();
        assert!(blocks[0].id == Some(7) && blocks[0].settings.is_none(), "{set}: {:?}", blocks[0].settings);
    }
}
