//! Paragraph numbers (Dokuman, `text/ids.rs`): a page edited with `BlockStyle::ids` has its
//! paragraphs numbered, and from then on a paragraph is the rows that carry its number.

use super::*;

/// Two paragraphs of two rows each, a wide gap between them, and a heading over them.
const PAGE: &str = "BT /F1 14 Tf 72 740 Td (A heading over the text) Tj ET \
                    BT /F1 11 Tf 72 700 Td (The first paragraph has a first row that reaches the margin) Tj 0 -13 Td (and a second row.) Tj ET \
                    BT /F1 11 Tf 72 650 Td (The second paragraph stands under it with a row of its own) Tj 0 -13 Td (and one more row.) Tj ET";

fn ids(doc: &Document) -> Vec<Option<u64>> {
    text::text_blocks(doc, 0).unwrap().iter().map(|b| b.id).collect()
}

fn texts(doc: &Document) -> Vec<String> {
    text::text_blocks(doc, 0).unwrap().iter().map(|b| b.text.clone()).collect()
}

fn with_ids() -> BlockStyle {
    BlockStyle { push_below: true, ids: true, ..BlockStyle::default() }
}

#[test]
fn an_edit_without_the_switch_writes_no_numbers() {
    let mut doc = text_page(PAGE);
    text::rewrite_block(&mut doc, 0, 1, Some("The first paragraph was typed again."), &BlockStyle { push_below: true, ..BlockStyle::default() })
        .unwrap();
    assert!(ids(&doc).iter().all(Option::is_none));
    assert!(!streams(&doc, 0).join("\n").contains("PCPara"));
}

#[test]
fn an_edit_numbers_every_paragraph_of_its_page_and_they_keep_their_numbers() {
    let mut doc = text_page(PAGE);
    let before = texts(&doc);
    assert_eq!(before.len(), 3, "{before:?}");
    text::rewrite_block(&mut doc, 0, 1, Some("The first paragraph was typed again."), &with_ids()).unwrap();
    let first = ids(&doc);
    assert_eq!(first.len(), 3);
    assert!(first.iter().all(Option::is_some), "{first:?}");
    let distinct: std::collections::HashSet<_> = first.iter().collect();
    assert_eq!(distinct.len(), 3, "each has a number of its own: {first:?}");
    assert_eq!(texts(&doc)[0], before[0]);
    assert_eq!(texts(&doc)[2], before[2]);

    // A second edit, and a save and reopening, leave every number as it is.
    text::rewrite_block(
        &mut doc,
        0,
        1,
        Some("The first paragraph was typed again, and once more with words enough for a second row of it."),
        &with_ids(),
    )
    .unwrap();
    assert_eq!(ids(&doc), first);
    assert_eq!(ids(&reopen(&doc)), first);
    assert_eq!(texts(&reopen(&doc)), texts(&doc));
}

#[test]
fn numbering_writes_nothing_the_second_time() {
    let mut doc = text_page(PAGE);
    text::ids::label_page(&mut doc, 0).unwrap();
    let once = streams(&doc, 0);
    text::ids::label_page(&mut doc, 0).unwrap();
    assert_eq!(streams(&doc, 0), once);
    // One marker before each row: the heading's, and two for each paragraph.
    assert_eq!(once.join("\n").matches("/PCPara").count(), 5, "{once:?}");
}

#[test]
fn rows_of_one_number_are_one_paragraph_however_far_apart() {
    // The second row stands four rows under the first: guessed, they are two paragraphs.
    let apart = "BT /F1 11 Tf 72 700 Td (The first row of a paragraph that reaches the margin here) Tj ET \
                 BT /F1 11 Tf 72 640 Td (and its second row, far under it.) Tj ET";
    assert_eq!(texts(&text_page(apart)).len(), 2);
    let numbered = "/PCPara <</ID 7>> BDC EMC BT /F1 11 Tf 72 700 Td (The first row of a paragraph that reaches the margin here) Tj ET \
                    /PCPara <</ID 7>> BDC EMC BT /F1 11 Tf 72 640 Td (and its second row, far under it.) Tj ET";
    let doc = text_page(numbered);
    assert_eq!(texts(&doc).len(), 1, "{:?}", texts(&doc));
    assert_eq!(ids(&doc), vec![Some(7)]);
}

#[test]
fn rows_of_different_numbers_are_different_paragraphs_however_close() {
    let close = "BT /F1 11 Tf 72 700 Td (The first row of a paragraph that reaches the margin here) Tj 0 -13 Td (and its second row.) Tj ET";
    assert_eq!(texts(&text_page(close)).len(), 1);
    let numbered = "BT /F1 11 Tf 72 700 Td /PCPara <</ID 7>> BDC EMC (The first row of a paragraph that reaches the margin here) Tj 0 -13 Td \
                    /PCPara <</ID 8>> BDC EMC (and its second row.) Tj ET";
    assert_eq!(ids(&text_page(numbered)), vec![Some(7), Some(8)]);
}

#[test]
fn a_line_end_typed_in_a_numbered_paragraph_makes_a_paragraph_with_a_new_number() {
    let mut doc = text_page(PAGE);
    text::rewrite_block(&mut doc, 0, 1, Some("The first paragraph was typed again."), &with_ids()).unwrap();
    let first = ids(&doc);
    let style = BlockStyle { paragraphs: true, list_item: true, ..with_ids() };
    text::rewrite_block(&mut doc, 0, 1, Some("The first paragraph\nwas typed again."), &style).unwrap();
    let now = ids(&doc);
    assert_eq!(texts(&doc).len(), 4, "{:?}", texts(&doc));
    assert_eq!(now[0], first[0]);
    assert_eq!(now[1], first[1], "the part before the line end keeps the number");
    assert_eq!(now[3], first[2], "the paragraph under it keeps its own");
    assert!(now[2].is_some() && !first.contains(&now[2]), "the new paragraph has a new one: {now:?}");
}

#[test]
fn deleted_rows_leave_no_marker_behind() {
    let mut doc = text_page(PAGE);
    for text in ["The first paragraph was typed again with many words so that it takes two rows of the page, or more.", "Short.", "Short again."] {
        text::rewrite_block(&mut doc, 0, 1, Some(text), &with_ids()).unwrap();
    }
    let rows: usize = text::text_blocks(&doc, 0).unwrap().iter().map(|b| b.rows.len()).sum();
    assert_eq!(streams(&doc, 0).join("\n").matches("/PCPara").count(), rows);
}
