//! Engine integration tests for Wave 1 authoring, rich text, auto-overflow pagination,
//! block reconstruction, font tools, and custom fallback font preference.

use crate::{BlockStyle, Edit, FontFamily, RangeStyle, Session, TextAlign, TextRenderMode, TextScript};

#[test]
fn create_text_block_on_blank_document_is_immediately_editable_and_undoable() {
    let mut s = Session::default();
    let blank = s.create_blank(612.0, 792.0, 1).unwrap();
    let id = s.open("blank.pdf", None, blank, None).unwrap();
    assert_eq!(s.get(id).unwrap().text_block_count(0), 0);

    let style = BlockStyle {
        family: Some((FontFamily::Times, false, false)),
        size: Some(13.0),
        color: Some([0.1, 0.1, 0.2]),
        ranges: vec![
            RangeStyle { range: 0..7, bold: Some(true), ..Default::default() },
            RangeStyle { range: 8..13, strikethrough: Some(true), ..Default::default() },
            RangeStyle { range: 14..15, script: Some(TextScript::Superscript), ..Default::default() },
        ],
        ..Default::default()
    };
    s.apply(
        id,
        Edit::CreateTextBlock {
            page: 0,
            rect: [72.0, 600.0, 540.0, 720.0],
            text: "Dokuman draft2 rich text creation works immediately.".into(),
            style,
        },
    )
    .unwrap();

    let doc = s.get(id).unwrap();
    assert_eq!(doc.text_block_count(0), 1);
    let blocks = doc.text_blocks(0);
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].text, "Dokuman draft2 rich text creation works immediately.");

    // Immediately edit the newly created block.
    s.apply(
        id,
        Edit::EditTextBlock {
            page: 0,
            block: 0,
            text: "Dokuman edited text!".into(),
            style: BlockStyle { italic: Some(true), ..Default::default() },
        },
    )
    .unwrap();
    assert_eq!(s.get(id).unwrap().text_blocks(0)[0].text, "Dokuman edited text!");
    assert!(s.get(id).unwrap().text_blocks(0)[0].italic);

    // Save -> reopen round-trip.
    let saved = s.save_bytes(id).unwrap();
    let reopened = s.open("reopened.pdf", None, saved, None).unwrap();
    assert_eq!(s.get(reopened).unwrap().text_block_count(0), 1);
    assert_eq!(s.get(reopened).unwrap().text_blocks(0)[0].text, "Dokuman edited text!");

    // Undo back to creation, then undo creation back to empty.
    s.undo(id).unwrap();
    assert_eq!(s.get(id).unwrap().text_blocks(0)[0].text, "Dokuman draft2 rich text creation works immediately.");
    s.undo(id).unwrap();
    assert_eq!(s.get(id).unwrap().text_block_count(0), 0);
}

#[test]
fn push_to_next_page_auto_appends_matching_page_in_one_undo_step() {
    let mut s = Session::default();
    // Use A4 dimensions (595 x 842) to verify the appended page inherits exact MediaBox dimensions.
    let blank = s.create_blank(595.0, 842.0, 1).unwrap();
    let id = s.open("auto_overflow.pdf", None, blank, None).unwrap();

    // Place a top paragraph and a second paragraph that overflows past the bottom margin.
    s.apply(
        id,
        Edit::CreateTextBlock {
            page: 0,
            rect: [72.0, 700.0, 520.0, 780.0],
            text: "Top paragraph stays on page one.".into(),
            style: BlockStyle { size: Some(12.0), ..Default::default() },
        },
    )
    .unwrap();
    s.apply(
        id,
        Edit::CreateTextBlock {
            page: 0,
            rect: [72.0, 4.0, 520.0, 32.0],
            text: "Overflow paragraph moves to new page two.".into(),
            style: BlockStyle { size: Some(12.0), ..Default::default() },
        },
    )
    .unwrap();

    assert_eq!(s.get(id).unwrap().info.pages.len(), 1);
    assert!(s.get(id).unwrap().page_overflows(0));

    // One atomic PushToNextPageAuto step appends page 2 (595x842) and pushes overflowed text onto it.
    s.apply(id, Edit::PushToNextPageAuto { page: 0 }).unwrap();

    let doc = s.get(id).unwrap();
    assert_eq!(doc.info.pages.len(), 2, "expected a new page appended");
    let p0 = &doc.info.pages[0];
    let p1 = &doc.info.pages[1];
    assert!((p1.width - p0.width).abs() < 0.1 && (p1.height - p0.height).abs() < 0.1, "new page must match MediaBox: {p0:?} vs {p1:?}");
    assert_eq!(doc.text_block_count(0), 1);
    assert_eq!(doc.text_blocks(0)[0].text, "Top paragraph stays on page one.");
    assert_eq!(doc.text_block_count(1), 1);
    assert_eq!(doc.text_blocks(1)[0].text, "Overflow paragraph moves to new page two.");

    // Single undo reverts BOTH the moved text AND the appended page!
    s.undo(id).unwrap();
    let doc = s.get(id).unwrap();
    assert_eq!(doc.info.pages.len(), 1, "single undo must remove the auto-appended page");
    assert_eq!(doc.text_block_count(0), 2);
}

#[test]
fn push_to_next_page_auto_uses_existing_next_page_without_appending() {
    let mut s = Session::default();
    let blank = s.create_blank(612.0, 792.0, 2).unwrap();
    let id = s.open("two_pages.pdf", None, blank, None).unwrap();

    s.apply(
        id,
        Edit::CreateTextBlock {
            page: 0,
            rect: [72.0, 680.0, 520.0, 740.0],
            text: "Page one heading.".into(),
            style: BlockStyle { size: Some(12.0), ..Default::default() },
        },
    )
    .unwrap();
    s.apply(
        id,
        Edit::CreateTextBlock {
            page: 0,
            rect: [72.0, 5.0, 520.0, 30.0],
            text: "Spills onto existing page two.".into(),
            style: BlockStyle { size: Some(12.0), ..Default::default() },
        },
    )
    .unwrap();
    s.apply(
        id,
        Edit::CreateTextBlock {
            page: 1,
            rect: [72.0, 680.0, 520.0, 740.0],
            text: "Existing page two body.".into(),
            style: BlockStyle { size: Some(12.0), ..Default::default() },
        },
    )
    .unwrap();

    s.apply(id, Edit::PushToNextPageAuto { page: 0 }).unwrap();
    let doc = s.get(id).unwrap();
    assert_eq!(doc.info.pages.len(), 2, "must not append a 3rd page when page 2 exists");
    assert_eq!(doc.text_block_count(0), 1);
    assert_eq!(doc.text_block_count(1), 2);
}

#[test]
fn join_split_remove_kerning_and_convert_to_outlines_via_session() {
    let mut s = Session::default();
    let blank = s.create_blank(612.0, 792.0, 1).unwrap();
    let id = s.open("tools.pdf", None, blank, None).unwrap();

    s.apply(
        id,
        Edit::CreateTextBlock {
            page: 0,
            rect: [72.0, 680.0, 400.0, 720.0],
            text: "Alpha part.".into(),
            style: BlockStyle { size: Some(12.0), ..Default::default() },
        },
    )
    .unwrap();
    s.apply(
        id,
        Edit::CreateTextBlock {
            page: 0,
            rect: [72.0, 620.0, 400.0, 660.0],
            text: "Beta part.".into(),
            style: BlockStyle { size: Some(12.0), ..Default::default() },
        },
    )
    .unwrap();
    assert_eq!(s.get(id).unwrap().text_block_count(0), 2);

    // Join blocks 0 and 1.
    s.apply(id, Edit::JoinTextBlocks { page: 0, blocks: vec![1, 0] }).unwrap();
    assert_eq!(s.get(id).unwrap().text_block_count(0), 1);
    assert_eq!(s.get(id).unwrap().text_blocks(0)[0].text, "Alpha part. Beta part.");

    // Split back at "Alpha part. ".
    s.apply(id, Edit::SplitTextBlock { page: 0, block: 0, at_char: "Alpha part. ".chars().count() }).unwrap();
    assert_eq!(s.get(id).unwrap().text_block_count(0), 2);
    assert_eq!(s.get(id).unwrap().text_blocks(0)[0].text, "Alpha part.");
    assert_eq!(s.get(id).unwrap().text_blocks(0)[1].text, "Beta part.");

    // Remove kerning on block 0.
    s.apply(id, Edit::RemoveKerning { page: 0, block: 0 }).unwrap();
    assert_eq!(s.get(id).unwrap().text_blocks(0)[0].text, "Alpha part.");

    // Convert block 1 to vector outlines.
    s.apply(id, Edit::ConvertTextToOutlines { page: 0, block: 1 }).unwrap();
    assert_eq!(s.get(id).unwrap().text_block_count(0), 1);
    assert_eq!(s.get(id).unwrap().text_blocks(0)[0].text, "Alpha part.");

    // Undo restores block 1 as editable text!
    s.undo(id).unwrap();
    assert_eq!(s.get(id).unwrap().text_block_count(0), 2);
    assert_eq!(s.get(id).unwrap().text_blocks(0)[1].text, "Beta part.");
}

#[test]
fn session_fallback_font_preference_getter_and_setter() {
    let mut s = Session::default();
    assert_eq!(s.fallback_font(), None);
    s.set_fallback_font(Some("  JetBrains Mono  ".into()));
    assert_eq!(s.fallback_font(), Some("JetBrains Mono"));
    s.set_fallback_font(Some("   ".into()));
    assert_eq!(s.fallback_font(), None);
    s.set_fallback_font(Some("DejaVu Sans".into()));
    assert_eq!(s.fallback_font(), Some("DejaVu Sans"));
    s.set_fallback_font(None);
    assert_eq!(s.fallback_font(), None);
}

#[test]
fn rich_authoring_showcase_saves_valid_pdf_for_pdfium_and_poppler() {
    let mut s = Session::default();
    let blank = s.create_blank(612.0, 792.0, 1).unwrap();
    let id = s.open("showcase.pdf", None, blank, None).unwrap();

    // 1. Outlined FillStroke title.
    s.apply(
        id,
        Edit::CreateTextBlock {
            page: 0,
            rect: [72.0, 700.0, 540.0, 740.0],
            text: "Dokuman Rich Text Showcase".into(),
            style: BlockStyle {
                family: Some((FontFamily::Helvetica, true, false)),
                size: Some(22.0),
                color: Some([0.1, 0.35, 0.75]),
                render_mode: Some(TextRenderMode::FillStroke),
                stroke_color: Some([0.05, 0.15, 0.35]),
                stroke_width: Some(0.6),
                align: Some(TextAlign::Center),
                ..Default::default()
            },
        },
    )
    .unwrap();

    // 2. Paragraph with superscript, subscript, strikethrough, bold, italic, space_after.
    let body = "Water is H2O and energy is E = mc2 with deleted text.\nSecond paragraph after space_after gap.";
    let h2o_idx = body.find('2').unwrap();
    let mc2_idx = body.rfind('2').unwrap();
    let del_idx = body.find("deleted").unwrap();
    s.apply(
        id,
        Edit::CreateTextBlock {
            page: 0,
            rect: [72.0, 520.0, 540.0, 680.0],
            text: body.into(),
            style: BlockStyle {
                family: Some((FontFamily::Times, false, false)),
                size: Some(13.0),
                space_after: Some(18.0),
                indent: Some(24.0),
                ranges: vec![
                    RangeStyle { range: h2o_idx..h2o_idx + 1, script: Some(TextScript::Subscript), ..Default::default() },
                    RangeStyle { range: mc2_idx..mc2_idx + 1, script: Some(TextScript::Superscript), ..Default::default() },
                    RangeStyle { range: del_idx..del_idx + 7, strikethrough: Some(true), color: Some([0.75, 0.1, 0.1]), ..Default::default() },
                ],
                ..Default::default()
            },
        },
    )
    .unwrap();

    // 3. Rotated stamp-like text block.
    s.apply(
        id,
        Edit::CreateTextBlock {
            page: 0,
            rect: [200.0, 400.0, 420.0, 440.0],
            text: "Rotated 15 degrees".into(),
            style: BlockStyle {
                italic: Some(true),
                size: Some(16.0),
                color: Some([0.0, 0.5, 0.2]),
                rotation: Some(15.0),
                word_spacing: Some(4.0),
                ..Default::default()
            },
        },
    )
    .unwrap();

    // 4. Outlined vector logo block.
    s.apply(
        id,
        Edit::CreateTextBlock {
            page: 0,
            rect: [72.0, 300.0, 400.0, 340.0],
            text: "Vector Outlines".into(),
            style: BlockStyle { size: Some(18.0), color: Some([0.4, 0.1, 0.5]), ..Default::default() },
        },
    )
    .unwrap();
    let last_idx = s.get(id).unwrap().text_block_count(0) - 1;
    s.apply(id, Edit::ConvertTextToOutlines { page: 0, block: last_idx }).unwrap();

    let bytes = s.save_bytes(id).unwrap();
    let out_path = "/tmp/carbon_wave1_showcase.pdf";
    std::fs::write(out_path, bytes.as_slice()).unwrap();

    // Round-trip reopen check.
    let reopened = s.open("showcase_reopened.pdf", None, bytes, None).unwrap();
    let blocks = s.get(reopened).unwrap().text_blocks(0);
    // Title + paragraph 1 + paragraph 2 (split by space_after gap) + rotated block;
    // "Vector Outlines" was converted to paths so it is no longer a text block.
    assert_eq!(blocks.len(), 4, "expected 4 text blocks (plus 1 outlined vector block)");
    assert!(blocks.iter().any(|b| b.text.contains("Dokuman Rich Text Showcase")));
    assert!(blocks.iter().any(|b| b.text.contains("H2O") && b.text.contains("mc2")));
    assert!(blocks.iter().any(|b| b.text.contains("Second paragraph after space_after gap.")));
    assert!(blocks.iter().any(|b| b.text.contains("Rotated 15 degrees") && (b.rotation - 15.0).abs() < 0.5));
    assert!(!blocks.iter().any(|b| b.text.contains("Vector Outlines")));
}

/// Select All then Delete empties every paragraph of a page, one edit each, in a batch: the page's
/// paragraphs go in one pass, the same result as emptying them one at a time, and one undo step
/// brings them all back.
#[test]
fn a_batch_that_empties_every_paragraph_of_a_page_leaves_the_page_without_text() {
    let mut s = Session::default();
    let blank = s.create_blank(595.0, 842.0, 1).unwrap();
    let id = s.open("empty_all.pdf", None, blank, None).unwrap();
    for (i, y) in [700.0, 600.0, 500.0, 400.0].into_iter().enumerate() {
        s.apply(
            id,
            Edit::CreateTextBlock {
                page: 0,
                rect: [72.0, y, 520.0, y + 40.0],
                text: format!("Paragraph number {i} of the page."),
                style: BlockStyle { size: Some(12.0), ..Default::default() },
            },
        )
        .unwrap();
    }
    assert_eq!(s.get(id).unwrap().text_block_count(0), 4);
    let empty = |block| Edit::EditTextBlock { page: 0, block, text: String::new(), style: BlockStyle { push_below: true, ..Default::default() } };
    s.apply(id, Edit::Batch { label: "Delete text".into(), edits: vec![empty(3), empty(2), empty(1), empty(0)] }).unwrap();
    assert_eq!(s.get(id).unwrap().text_block_count(0), 0);
    s.undo(id).unwrap();
    let doc = s.get(id).unwrap();
    assert_eq!(doc.text_block_count(0), 4);
    assert_eq!(doc.text_blocks(0)[0].text, "Paragraph number 0 of the page.");
}

/// A one-page document whose content goes under the default bottom margin, as a tiny "Powered by"
/// line at the foot of a page does (Dokuman, tests/13_stress_blendmode_transparency.pdf): the page
/// overflowed before anything was typed on it, and one letter typed anywhere added a page for that
/// line. Told how low the page went before the typing, the push leaves the page as it is.
#[test]
fn push_to_next_page_auto_from_adds_no_page_for_what_was_already_that_low() {
    let mut s = Session::default();
    let blank = s.create_blank(595.0, 842.0, 1).unwrap();
    let id = s.open("foot_line.pdf", None, blank, None).unwrap();
    let block = |s: &mut Session, y: f64, text: &str| {
        s.apply(
            id,
            Edit::CreateTextBlock {
                page: 0,
                rect: [72.0, y, 520.0, y + 28.0],
                text: text.into(),
                style: BlockStyle { size: Some(12.0), ..Default::default() },
            },
        )
        .unwrap();
    };
    block(&mut s, 700.0, "Top paragraph stays on page one.");
    let above_foot = s.get(id).unwrap().page_lowest(0).unwrap();
    block(&mut s, 4.0, "A line at the very foot of the page.");
    let lowest = s.get(id).unwrap().page_lowest(0).unwrap();
    assert!(lowest < 36.0, "{lowest}");
    // By the default bottom margin alone the page overflows, before anything was typed.
    assert!(s.get(id).unwrap().page_overflows(0));
    assert!(!s.get(id).unwrap().page_overflows_from(0, lowest));

    // A letter typed in the top paragraph: nothing moves and no page is added.
    s.apply(id, Edit::EditTextBlock { page: 0, block: 0, text: "Top paragraph stays on page one!".into(), style: Default::default() }).unwrap();
    assert!(s.apply(id, Edit::PushToNextPageAutoFrom { page: 0, lowest }).is_err());
    let doc = s.get(id).unwrap();
    assert_eq!(doc.info.pages.len(), 1);
    assert_eq!(doc.text_block_count(0), 2);

    // What went lower than the page did before still moves on to a new page.
    s.apply(id, Edit::PushToNextPageAutoFrom { page: 0, lowest: above_foot }).unwrap();
    let doc = s.get(id).unwrap();
    assert_eq!(doc.info.pages.len(), 2);
    assert_eq!(doc.text_blocks(0)[0].text, "Top paragraph stays on page one!");
    assert_eq!(doc.text_blocks(1)[0].text, "A line at the very foot of the page.");
}
