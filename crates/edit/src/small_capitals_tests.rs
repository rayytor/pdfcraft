//! Small capitals drawn with a font's capitals (InDesign, Dokuman: a report's headings and
//! running heads): the page draws `UMMARY` and says by `/ActualText` that it reads "ummary". A
//! rewrite keeps those glyphs, gives a letter typed among them its capital's glyph too, and says
//! what each reads as. And two things the same headings showed: a heading drawn twice a third of
//! a point apart (a fake bold) is edited as one, and a heading over a line in another font and
//! size is not a row that wraps into it.

use super::*;

fn page_text(doc: &Document) -> String {
    streams(doc, 0).join("\n")
}

#[test]
fn small_capitals_keep_their_glyphs_through_an_edit() {
    // A running head: the page number at 11 points, the word at 8.
    let content = "BT /F1 1 Tf 11 0 0 11 72 700 Tm (2 ) Tj 8 0 0 8 81.174 700 Tm (S) Tj /Span <</ActualText (ummary)>> BDC (UMMARY) Tj EMC ET";
    let mut doc = text_page(content);
    assert_eq!(text::text_blocks(&doc, 0).unwrap()[0].editor_text, "2 Summary");
    text::rewrite_block(&mut doc, 0, 0, Some("2 Summry"), &BlockStyle::default()).unwrap();
    for doc in [&doc, &reopen(&doc)] {
        assert_eq!(text::text_blocks(doc, 0).unwrap()[0].editor_text, "2 Summry", "it reads as typed");
        let drawn = page_text(doc);
        assert!(drawn.contains("(UMMRY)"), "the small capitals are still the capitals' glyphs: {drawn}");
        assert!(!drawn.contains("ummry) Tj") && !drawn.contains("(Summry)"), "none became a small letter: {drawn}");
    }
}

#[test]
fn a_letter_typed_among_small_capitals_is_one() {
    // With a body line that shows where the page's right margin is: the head has room to grow.
    let content = "BT /F1 1 Tf 11 0 0 11 72 700 Tm (2 ) Tj 8 0 0 8 81.174 700 Tm (S) Tj /Span <</ActualText (ummary)>> BDC (UMMARY) Tj EMC ET \
                   BT /F1 11 Tf 72 600 Td (A line of the body under it, which reaches the right margin of the page.) Tj ET";
    let mut doc = text_page(content);
    // As Dokuman edits: the text below makes room.
    let style = BlockStyle { push_below: true, ..BlockStyle::default() };
    text::rewrite_block(&mut doc, 0, 0, Some("2 Summaery"), &style).unwrap();
    for doc in [&doc, &reopen(&doc)] {
        assert_eq!(text::text_blocks(doc, 0).unwrap()[0].editor_text, "2 Summaery");
        let drawn = page_text(doc);
        assert!(drawn.contains("(UMMAERY)"), "the typed e is drawn with E: {drawn}");
    }
    // In a paragraph of one size too.
    let mut doc = text_page(
        "BT /F1 8 Tf 72 700 Td (S) Tj /Span <</ActualText (ummary)>> BDC (UMMARY) Tj EMC ET \
         BT /F1 11 Tf 72 600 Td (A line of the body under it, which reaches the right margin of the page.) Tj ET",
    );
    text::rewrite_block(&mut doc, 0, 0, Some("Summaery"), &style).unwrap();
    assert_eq!(text::text_blocks(&doc, 0).unwrap()[0].editor_text, "Summaery");
    let drawn = page_text(&doc);
    assert!(drawn.contains("(UMMAERY)"), "{drawn}");
}

/// The glyphs a span only tells the case of are measured as themselves: measured from the
/// span's text instead, the hyphen before a capital's span was drawn at twice its width.
#[test]
fn a_run_with_a_recased_span_is_not_stretched() {
    let content = "BT /F1 1 Tf 18 0 0 18 72 700 Tm (-) Tj /Span <</ActualText (r)>> BDC (R) Tj EMC 12 0 0 12 91 700 Tm (un and more) Tj ET";
    let mut doc = text_page(content);
    text::rewrite_block(&mut doc, 0, 0, Some("-run and mor"), &BlockStyle::default()).unwrap();
    let drawn = page_text(&doc);
    let scales: Vec<f64> = drawn.lines().filter_map(|l| l.strip_suffix(" Tz")).filter_map(|n| n.trim().parse().ok()).collect();
    assert!(scales.iter().all(|s| (*s - 100.0).abs() < 5.0), "no run is set wider: {scales:?} in {drawn}");
}

/// A fake bold draws the heading again a third of a point higher. The rewrite replaces both
/// copies with the new text; the check of what the page shows afterwards counts them as one.
#[test]
fn a_heading_drawn_twice_a_little_apart_is_edited_as_one() {
    let content = "BT /F1 22 Tf 1 0 0 1 72 700 Tm (Contents) Tj 1 0 0 1 72 700.37 Tm (Contents) Tj ET";
    let mut doc = text_page(content);
    text::rewrite_block(&mut doc, 0, 0, Some("Conents"), &BlockStyle::default()).expect("not refused for the copy's letters");
    let lines = text::text_lines(&doc, 0).unwrap();
    assert_eq!(lines.iter().map(|l| l.text.trim()).collect::<Vec<_>>(), ["Conents"], "the new text is all that shows");
}

/// A heading whose row fills the width, over a line in another font and a much smaller size: the
/// line is a paragraph of its own (the Federal Reserve's report). Of nearly the heading's size,
/// with no room left in the heading's row, the two are one paragraph, and the line is still no
/// wrap of the heading: typing in the heading moves no word of it down.
#[test]
fn a_row_in_another_font_and_size_is_a_line_of_its_own() {
    let heading = "Statement on Longer-Run Goals and Monetary Policy Strategy";
    let under = "Adopted effective January 24, 2012; as reaffirmed";
    let blocks = |size: f64| {
        let doc = text_page(&format!(
            "BT /F1 18 Tf 1 0 0 1 66 702 Tm ({heading}) Tj /F6 {size} Tf 1 0 0 1 66 682 Tm ({under}) Tj \
             /F1 18 Tf 1 0 0 1 66 400 Tm ({heading}) Tj ET"
        ));
        text::text_blocks(&doc, 0).unwrap().into_iter().map(|b| b.reflow_text).collect::<Vec<_>>()
    };
    assert_eq!(blocks(11.0), [heading, under, heading]);
    assert_eq!(blocks(13.0), [format!("{heading}\n{under}"), heading.to_owned()]);
}

/// A one-row heading over a ragged column that nearly fills the page: typed on, it goes on to
/// the mirror of the left margin, not just to the column's widest row.
#[test]
fn a_heading_over_a_ragged_column_has_the_room_up_to_the_mirrored_margin() {
    // Left margin 66 of a page 600 wide: the frame ends at 534. The body's rows end near 507.
    let body = "BT /F1 1 Tf 10 0 0 10 66 660 Tm (The Committee seeks to explain its monetary policy decisions to the public as clearly as it can now..) Tj \
                10 0 0 10 66 648 Tm (Such clarity facilitates well-informed decisionmaking by households and businesses, and more.) Tj ET";
    let content = format!("BT /F1 1 Tf 18 0 0 18 66 702 Tm (Statement on these Goals and Monetary Policy Strateg) Tj ET {body}");
    let mut doc = text_page(&content);
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 2, "{:?}", blocks.iter().map(|b| (&b.editor_text, b.rect)).collect::<Vec<_>>());
    let (heading, column) = (blocks[0].rect, blocks[1].rect);
    assert!(heading[2] < column[2] && column[2] < 534.0 && column[2] - 66.0 > 0.9 * (534.0 - 66.0), "{heading:?} {column:?}");
    let style = BlockStyle { push_below: true, ..BlockStyle::default() };
    text::rewrite_block(&mut doc, 0, 0, Some("Statement on these Goals and Monetary Policy Strategy"), &style).unwrap();
    let after = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(after[0].editor_text, "Statement on these Goals and Monetary Policy Strategy", "still one row");
    assert!(after[0].rect[2] > column[2], "past the column's widest row: {:?}", after[0].rect);
}
