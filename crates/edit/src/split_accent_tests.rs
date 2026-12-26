//! A letter whose glyph is drawn whole and said by `/ActualText` to read as the letter and a loose
//! accent (InDesign, Dokuman: "ü" as "u" and U+0308 in a Turkish school book) reads as the glyph.
//! Otherwise the accent, which the font has no glyph for, was drawn from another font, or refused
//! the whole paragraph as soon as an edit above it made its row wrap anew.
use super::*;
use crate::kept_rows_tests::page;

const PARAGRAPH: &str = "BT /F1 10 Tf 72 700 Td (The quick brown fox jumps over the lazy dog while) Tj \
     0 -14 Td (the sun sets d) Tj /Span <</ActualText <FEFF00750308>>> BDC (\\374) Tj EMC (nya behind the hills and then) Tj \
     0 -14 Td (everybody goes home for a warm dinner.) Tj ET";

#[test]
fn a_letter_said_to_be_a_letter_and_an_accent_reads_as_its_glyph() {
    let doc = page(PARAGRAPH);
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1);
    assert!(blocks[0].editor_text.contains("sets d\u{fc}nya behind"), "{}", blocks[0].editor_text);
}

#[test]
fn a_row_with_such_a_letter_wraps_anew_with_the_letter_in_its_own_font() {
    let mut doc = page(PARAGRAPH);
    let draft = text::text_blocks(&doc, 0).unwrap()[0].editor_text.replacen("sun ", "", 1);
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle::default()).unwrap();
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert!(blocks[0].editor_text.contains("sets d\u{fc}nya behind"), "{}", blocks[0].editor_text);
    let content = String::from_utf8_lossy(&crate::tests::page_content_bytes(&doc, 0)).into_owned();
    assert!(!content.contains("ActualText"), "{content}");
    let fonts: std::collections::HashSet<&str> = content.split_whitespace().filter(|w| w.starts_with("/F")).collect();
    assert_eq!(fonts, std::collections::HashSet::from(["/F1"]), "{content}");
}

/// The glyph "ü" (InDesign, Dokuman: "İ" in the heading "MAİ VE SİYAH") said to read as the bare
/// letter: a rewrite wrote the bare letter's glyph, and the heading lost its dots.
#[test]
fn a_letter_said_to_be_without_its_accent_keeps_its_glyph() {
    let mut doc = page(&PARAGRAPH.replace("<FEFF00750308>", "<FEFF0075>"));
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert!(blocks[0].editor_text.contains("sets d\u{fc}nya behind"), "{}", blocks[0].editor_text);
    let draft = blocks[0].editor_text.replacen("sun ", "", 1);
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle::default()).unwrap();
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert!(blocks[0].editor_text.contains("sets d\u{fc}nya behind"), "{}", blocks[0].editor_text);
}

/// What a span says stands where it is another letter than the glyph's, not the glyph's bare one.
#[test]
fn a_letter_said_to_be_another_one_reads_as_that() {
    let doc = page(&PARAGRAPH.replace("<FEFF00750308>", "<FEFF006F>"));
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert!(blocks[0].editor_text.contains("sets donya behind"), "{}", blocks[0].editor_text);
}
