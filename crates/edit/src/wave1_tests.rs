//! Unit tests for Wave 1 rich-text styling, authoring, reconstruction, and font tools.

use std::sync::Arc;

use pdfcraft_cos::Document;

use crate::added::{Align, Family};
use crate::text::{
    BlockStyle, RangeStyle, TextRenderMode, TextScript, convert_text_to_outlines, create_text_block, join_text_blocks, page_drawings, page_overflows,
    push_to_next_page, remove_kerning, rewrite_block, split_text_block, text_blocks, text_lines, with_fallback_font,
};

fn make_pdf(pages_content: &[&str], extra_fonts: &str) -> Document {
    let count = pages_content.len();
    let kids: Vec<String> = (0..count).map(|i| format!("{} 0 R", 3 + i)).collect();
    let mut objs: Vec<String> =
        vec!["<< /Type /Catalog /Pages 2 0 R >>".into(), format!("<< /Type /Pages /Kids [{}] /Count {count} >>", kids.join(" "))];
    for i in 0..count {
        let content_obj = 3 + count + i;
        let font_obj = 3 + 2 * count;
        objs.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {content_obj} 0 R /Resources << /Font << /F1 {font_obj} 0 R {extra_fonts} >> >> >>"
        ));
    }
    for body in pages_content {
        objs.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()));
    }
    objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into());
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    Document::open(Arc::new(out)).unwrap()
}

fn blank_pdf(pages: usize) -> Document {
    let contents = vec![""; pages];
    make_pdf(&contents, "")
}

fn reopen(doc: &Document) -> Document {
    let bytes = pdfcraft_cos::write_full(doc, &pdfcraft_cos::SaveOptions::default()).unwrap();
    Document::open(Arc::new(bytes)).unwrap()
}

fn page_stream_text(doc: &Document, page: usize) -> String {
    let p = pdfcraft_model::page(doc, page).unwrap();
    let streams = crate::text::content_streams(doc, &p.dict).unwrap();
    streams.into_iter().map(|s| String::from_utf8_lossy(&s.data).into_owned()).collect::<Vec<_>>().join("\n")
}

#[test]
fn superscript_and_subscript_scale_size_and_emit_text_rise() {
    // Range-level superscript and subscript on "H2O and E=mc2".
    let mut doc = make_pdf(&["BT /F1 12 Tf 72 700 Td (H2O and E=mc2) Tj ET"], "");
    let style = BlockStyle {
        ranges: vec![
            RangeStyle { range: 1..2, script: Some(TextScript::Subscript), ..Default::default() },
            RangeStyle { range: 12..13, script: Some(TextScript::Superscript), ..Default::default() },
        ],
        ..Default::default()
    };
    rewrite_block(&mut doc, 0, 0, Some("H2O and E=mc2"), &style).unwrap();
    let doc = reopen(&doc);
    let stream = page_stream_text(&doc, 0);
    // 12 * 0.62 = 7.44; subscript rise = -0.18 * 12 = -2.16; superscript rise = 0.35 * 12 = 4.2.
    assert!(stream.contains("-2.16 Ts"), "expected negative Ts for subscript: {stream}");
    assert!(stream.contains("4.2 Ts"), "expected positive Ts for superscript: {stream}");
    assert!(stream.contains("7.44 Tf"), "expected 0.62x Tf size: {stream}");
    let blocks = text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].text, "H2O and E=mc2");

    // Block-level superscript on single-style path.
    let mut doc2 = make_pdf(&["BT /F1 10 Tf 72 700 Td (Footnote) Tj ET"], "");
    rewrite_block(&mut doc2, 0, 0, Some("Footnote"), &BlockStyle { script: Some(TextScript::Superscript), ..Default::default() }).unwrap();
    let doc2 = reopen(&doc2);
    let s2 = page_stream_text(&doc2, 0);
    assert!(s2.contains("3.5 Ts"), "expected +3.5 Ts for 10pt superscript: {s2}");
    assert!(s2.contains("6.2 Tf"), "expected 6.2 Tf for 10pt superscript: {s2}");
    assert_eq!(text_blocks(&doc2, 0).unwrap()[0].text, "Footnote");
}

#[test]
fn render_mode_stroke_and_fill_stroke_emit_tr_rg_w_and_reset_tr_zero() {
    // Block-level FillStroke.
    let mut doc = make_pdf(&["BT /F1 18 Tf 72 700 Td (Outlined Heading) Tj ET"], "");
    let style = BlockStyle {
        render_mode: Some(TextRenderMode::FillStroke),
        stroke_color: Some([0.1, 0.2, 0.8]),
        stroke_width: Some(1.5),
        ..Default::default()
    };
    rewrite_block(&mut doc, 0, 0, Some("Outlined Heading"), &style).unwrap();
    let doc = reopen(&doc);
    let s = page_stream_text(&doc, 0);
    assert!(s.contains("2 Tr"), "expected 2 Tr: {s}");
    assert!(s.contains("0.1 0.2 0.8 RG"), "expected stroke RG: {s}");
    assert!(s.contains("1.5 w"), "expected stroke width: {s}");
    assert!(s.contains("0 Tr"), "expected Tr 0 reset after run: {s}");
    assert_eq!(text_blocks(&doc, 0).unwrap()[0].text, "Outlined Heading");

    // Range-level Stroke on one word.
    let mut doc2 = make_pdf(&["BT /F1 14 Tf 72 700 Td (Fill and Hollow) Tj ET"], "");
    let style2 = BlockStyle {
        ranges: vec![RangeStyle {
            range: 9..15,
            render_mode: Some(TextRenderMode::Stroke),
            stroke_color: Some([0.9, 0.1, 0.1]),
            stroke_width: Some(0.8),
            ..Default::default()
        }],
        ..Default::default()
    };
    rewrite_block(&mut doc2, 0, 0, Some("Fill and Hollow"), &style2).unwrap();
    let doc2 = reopen(&doc2);
    let s2 = page_stream_text(&doc2, 0);
    assert!(s2.contains("1 Tr"), "expected 1 Tr for stroked range: {s2}");
    assert!(s2.contains("0.9 0.1 0.1 RG"), "expected stroke color RG: {s2}");
    assert!(s2.contains("0.8 w"), "expected stroke width 0.8 w: {s2}");
    assert!(s2.contains("0 Tr"), "expected 0 Tr reset after range: {s2}");
    assert_eq!(text_blocks(&doc2, 0).unwrap()[0].text, "Fill and Hollow");
}

#[test]
fn block_level_italic_toggles_slant_without_overriding_family() {
    // Helvetica -> Helvetica-Oblique.
    let mut doc = make_pdf(&["BT /F1 12 Tf 72 700 Td (Slanted sans) Tj ET"], "");
    rewrite_block(&mut doc, 0, 0, Some("Slanted sans"), &BlockStyle { italic: Some(true), ..Default::default() }).unwrap();
    let doc = reopen(&doc);
    let b = &text_blocks(&doc, 0).unwrap()[0];
    assert!(b.italic, "block should be italic: {b:?}");
    assert_eq!(b.base_font, "Helvetica-Oblique");

    // Times-Roman -> Times-Italic (preserves serif family).
    let mut doc2 = make_pdf(
        &["BT /F2 12 Tf 72 700 Td (Slanted serif) Tj ET"],
        "/F2 << /Type /Font /Subtype /Type1 /BaseFont /Times-Roman /Encoding /WinAnsiEncoding >>",
    );
    rewrite_block(&mut doc2, 0, 0, Some("Slanted serif"), &BlockStyle { italic: Some(true), ..Default::default() }).unwrap();
    let doc2 = reopen(&doc2);
    let b2 = &text_blocks(&doc2, 0).unwrap()[0];
    assert!(b2.italic);
    assert_eq!(b2.base_font, "Times-Italic");
}

#[test]
fn strikethrough_draws_line_above_baseline_for_block_and_range() {
    let mut doc = make_pdf(&["BT /F1 12 Tf 72 700 Td (Crossed out) Tj ET"], "");
    rewrite_block(&mut doc, 0, 0, Some("Crossed out"), &BlockStyle { color: Some([0.8, 0.0, 0.0]), strikethrough: Some(true), ..Default::default() })
        .unwrap();
    let doc = reopen(&doc);
    let drawings = page_drawings(&doc, 0).unwrap();
    assert_eq!(drawings.len(), 1, "expected one strikethrough stroke: {drawings:?}");
    // 700 + 0.32 * 12 = 703.84.
    assert!((drawings[0].rect[1] - 703.84).abs() < 0.1, "strike y = {:?}", drawings[0].rect);

    // Range-level strikethrough.
    let mut doc2 = make_pdf(&["BT /F1 12 Tf 72 700 Td (Keep Drop Keep) Tj ET"], "");
    let style2 = BlockStyle {
        ranges: vec![RangeStyle { range: 5..9, color: Some([0.0, 0.5, 0.0]), strikethrough: Some(true), ..Default::default() }],
        ..Default::default()
    };
    rewrite_block(&mut doc2, 0, 0, Some("Keep Drop Keep"), &style2).unwrap();
    let doc2 = reopen(&doc2);
    let drawings2 = page_drawings(&doc2, 0).unwrap();
    assert_eq!(drawings2.len(), 1, "expected one range strikethrough stroke: {drawings2:?}");
    assert!((drawings2[0].rect[1] - 703.84).abs() < 0.1, "range strike y = {:?}", drawings2[0].rect);
}

#[test]
fn word_spacing_emits_tw_and_wraps_wider_lines() {
    let mut doc = make_pdf(&["BT /F1 12 Tf 72 700 Td (one two three four five) Tj ET"], "");
    rewrite_block(
        &mut doc,
        0,
        0,
        Some("one two three four five"),
        &BlockStyle { width: Some(150.0), word_spacing: Some(15.0), ..Default::default() },
    )
    .unwrap();
    let doc = reopen(&doc);
    let s = page_stream_text(&doc, 0);
    assert!(s.contains("15 Tw"), "expected 15 Tw in stream: {s}");
    let lines = text_lines(&doc, 0).unwrap();
    assert!(lines.len() >= 2, "wide word spacing should wrap into 2+ lines: {lines:?}");
}

#[test]
fn space_after_adds_gap_after_hard_breaks_and_pushes_below() {
    let mut doc = make_pdf(&["BT /F1 12 Tf 72 700 Td (First para) Tj ET\nBT /F1 12 Tf 72 670 Td (Below block) Tj ET"], "");
    let before_below = text_blocks(&doc, 0).unwrap()[1].rect[3];
    rewrite_block(
        &mut doc,
        0,
        0,
        Some("Para one\nPara two"),
        &BlockStyle { space_after: Some(20.0), push_below: true, width: Some(300.0), ..Default::default() },
    )
    .unwrap();
    let doc = reopen(&doc);
    let lines = text_lines(&doc, 0).unwrap();
    let y1 = lines.iter().find(|l| l.text.contains("Para one")).unwrap().baseline()[1];
    let y2 = lines.iter().find(|l| l.text.contains("Para two")).unwrap().baseline()[1];
    // Leading (~14.4) + space_after (20.0) ≈ 34.4.
    assert!(y1 - y2 > 30.0, "expected space_after gap between hard-break lines: y1={y1}, y2={y2}");
    let after_below = text_blocks(&doc, 0).unwrap().iter().find(|b| b.text.contains("Below block")).unwrap().rect[3];
    // Original block grew by 1 line + 20pt space_after, plus push_below added space_after.
    assert!(before_below - after_below > 35.0, "expected below block pushed further down: before={before_below}, after={after_below}");
}

#[test]
fn indent_shifts_lines_and_clamps_negative_outdent_at_zero() {
    let mut doc = make_pdf(&["BT /F1 12 Tf 72 700 Td (Indented text) Tj ET"], "");
    rewrite_block(&mut doc, 0, 0, Some("Indented text"), &BlockStyle { indent: Some(36.0), ..Default::default() }).unwrap();
    let doc = reopen(&doc);
    let left = text_blocks(&doc, 0).unwrap()[0].rect[0];
    assert!((left - 108.0).abs() < 1.0, "expected left ≈ 108, got {left}");

    // Negative outdent past page left margin clamps cleanly at >= 0.
    let mut doc2 = make_pdf(&["BT /F1 12 Tf 40 700 Td (Outdented text) Tj ET"], "");
    rewrite_block(&mut doc2, 0, 0, Some("Outdented text"), &BlockStyle { indent: Some(-200.0), ..Default::default() }).unwrap();
    let doc2 = reopen(&doc2);
    let left2 = text_blocks(&doc2, 0).unwrap()[0].rect[0];
    assert!((-0.01..5.0).contains(&left2), "expected left clamped at 0, got {left2}");
}

#[test]
fn rotation_turns_text_block_ccw_and_can_reset_to_zero() {
    let mut doc = make_pdf(&["BT /F1 12 Tf 200 400 Td (Rotated block) Tj ET"], "");
    rewrite_block(&mut doc, 0, 0, Some("Rotated block"), &BlockStyle { rotation: Some(30.0), ..Default::default() }).unwrap();
    let doc = reopen(&doc);
    let b = &text_blocks(&doc, 0).unwrap()[0];
    assert!((b.rotation - 30.0).abs() < 0.2, "expected rotation ≈ 30°, got {}", b.rotation);
    assert_eq!(b.text, "Rotated block");

    let mut doc = doc;
    rewrite_block(&mut doc, 0, 0, Some("Rotated block"), &BlockStyle { rotation: Some(0.0), ..Default::default() }).unwrap();
    let doc = reopen(&doc);
    let b2 = &text_blocks(&doc, 0).unwrap()[0];
    assert!(b2.rotation.abs() < 0.2, "expected rotation reset to 0°, got {}", b2.rotation);
}

#[test]
fn create_text_block_on_blank_page_wraps_and_supports_rich_ranges() {
    let mut doc = blank_pdf(1);
    assert!(text_blocks(&doc, 0).unwrap().is_empty());
    let style = BlockStyle {
        family: Some((Family::Times, false, false)),
        size: Some(12.0),
        align: Some(Align::Left),
        ranges: vec![
            RangeStyle { range: 0..5, bold: Some(true), color: Some([0.1, 0.3, 0.7]), ..Default::default() },
            RangeStyle { range: 6..11, strikethrough: Some(true), ..Default::default() },
        ],
        ..Default::default()
    };
    let text = "Hello world from a freshly created rich text paragraph that wraps cleanly.";
    create_text_block(&mut doc, 0, [72.0, 500.0, 260.0, 720.0], text, &style).unwrap();
    let blocks = text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].text, text);
    assert!(blocks[0].rows.len() >= 2, "text should wrap inside 188pt width: {:?}", blocks[0].rows);
    assert!(blocks[0].rect[2] <= 265.0, "right edge should stay inside rect: {:?}", blocks[0].rect);

    // Reload and verify immediate editability.
    let mut doc = reopen(&doc);
    rewrite_block(&mut doc, 0, 0, Some("Updated paragraph text"), &BlockStyle::default()).unwrap();
    let doc = reopen(&doc);
    assert_eq!(text_blocks(&doc, 0).unwrap()[0].text, "Updated paragraph text");
}

#[test]
fn create_text_block_handles_empty_and_whitespace_gracefully() {
    let mut doc = blank_pdf(1);
    create_text_block(&mut doc, 0, [72.0, 600.0, 400.0, 720.0], "", &BlockStyle::default()).unwrap();
    create_text_block(&mut doc, 0, [72.0, 500.0, 400.0, 580.0], "   ", &BlockStyle::default()).unwrap();
    let doc = reopen(&doc);
    assert!(text_blocks(&doc, 0).unwrap().is_empty());
}

#[test]
fn join_and_split_text_blocks_round_trip_cleanly() {
    let mut doc = make_pdf(
        &[
            "BT /F1 12 Tf 72 700 Td (First paragraph.) Tj ET\nBT /F1 12 Tf 72 640 Td (Second paragraph.) Tj ET\nBT /F1 12 Tf 72 580 Td (Third paragraph.) Tj ET",
        ],
        "",
    );
    assert_eq!(text_blocks(&doc, 0).unwrap().len(), 3);
    // Pass out-of-order indices to verify reading-order sorting.
    join_text_blocks(&mut doc, 0, &[2, 0, 1]).unwrap();
    let mut doc = reopen(&doc);
    let blocks = text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].text, "First paragraph. Second paragraph. Third paragraph.");

    // Split back at "First paragraph. " boundary.
    let split_at = "First paragraph. ".chars().count();
    split_text_block(&mut doc, 0, 0, split_at).unwrap();
    let doc = reopen(&doc);
    let split = text_blocks(&doc, 0).unwrap();
    assert_eq!(split.len(), 2, "expected 2 blocks after split: {split:?}");
    assert_eq!(split[0].text, "First paragraph.");
    assert_eq!(split[1].text, "Second paragraph. Third paragraph.");
    assert!(split[0].rect[1] > split[1].rect[3], "second half must sit cleanly below first half: {:?} vs {:?}", split[0].rect, split[1].rect);
}

#[test]
fn remove_kerning_strips_irregular_tj_adjustments() {
    let mut doc = make_pdf(&["BT /F1 12 Tf 0.1 0.2 0.3 rg 72 700 Td [(H) -120 (e) 90 (l) -80 (l) 110 (o)] TJ ET"], "");
    let before = text_blocks(&doc, 0).unwrap()[0].clone();
    assert!(page_stream_text(&doc, 0).contains("TJ"));

    remove_kerning(&mut doc, 0, 0).unwrap();
    let doc = reopen(&doc);
    let stream = page_stream_text(&doc, 0);
    assert!(!stream.contains("TJ"), "irregular TJ kerning should be removed: {stream}");
    let after = text_blocks(&doc, 0).unwrap()[0].clone();
    assert_eq!(after.text, "Hello");
    assert_eq!(after.base_font, before.base_font);
    assert!((after.size - before.size).abs() < 0.01);
    assert!((after.rect[0] - before.rect[0]).abs() < 0.5);
    assert!((after.rect[1] - before.rect[1]).abs() < 1.0);
}

#[test]
fn convert_text_to_outlines_emits_vector_paths_and_refuses_type3() {
    let mut doc = make_pdf(&["BT /F1 16 Tf 0.2 0.4 0.6 rg 72 700 Td (Vector) Tj ET"], "");
    assert_eq!(text_blocks(&doc, 0).unwrap().len(), 1);
    convert_text_to_outlines(&mut doc, 0, 0).unwrap();
    let doc = reopen(&doc);
    assert!(text_blocks(&doc, 0).unwrap().is_empty(), "text should be replaced by vector paths");
    let stream = page_stream_text(&doc, 0);
    assert!(stream.contains(" m\n") && stream.contains(" c\n") && stream.contains("\nf\n"), "expected vector path operators m/c/f: {stream}");
    assert!(!page_drawings(&doc, 0).unwrap().is_empty(), "page_drawings should see converted vector paths");

    // Type 3 bitmap/procedural font must return a clear EditError.
    let type3_font = "/F3 << /Type /Font /Subtype /Type3 /Name /MyBitmap /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 65 /Widths [600] /Encoding << /Type /Encoding /Differences [65 /A] >> /CharProcs << /A << /Length 16 >> >> >>";
    let mut doc3 = make_pdf(&["BT /F3 12 Tf 72 700 Td (A) Tj ET"], type3_font);
    let err = convert_text_to_outlines(&mut doc3, 0, 0).unwrap_err();
    assert!(err.to_string().contains("Type 3"), "expected Type 3 outline error, got: {err}");
}

#[test]
fn standalone_page_overflow_detects_and_splits_when_second_page_exists() {
    let mut doc = blank_pdf(1);
    // Create a tall paragraph near the bottom edge so lines extend below the 36pt default margin.
    let lines_text = "Row one\nRow two\nRow three\nRow four\nRow five\nRow six";
    create_text_block(&mut doc, 0, [72.0, 10.0, 400.0, 90.0], lines_text, &BlockStyle { size: Some(12.0), ..Default::default() }).unwrap();
    assert!(page_overflows(&doc, 0).unwrap(), "single page with lines below 36pt margin should report overflow");

    // On a 2-page doc with blank page 2, push_to_next_page splits band 0 cleanly across pages.
    let mut doc2 = blank_pdf(2);
    create_text_block(&mut doc2, 0, [72.0, 10.0, 400.0, 90.0], lines_text, &BlockStyle { size: Some(12.0), ..Default::default() }).unwrap();
    assert!(push_to_next_page(&mut doc2, 0).unwrap());
    let doc2 = reopen(&doc2);
    assert!(!text_blocks(&doc2, 0).unwrap().is_empty());
    assert!(!text_blocks(&doc2, 1).unwrap().is_empty());
}

#[test]
fn preferred_fallback_font_is_tried_first_when_subset_lacks_glyphs() {
    // Scan the repository's own static TTF fonts (Inter + JetBrains Mono).
    let fonts_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
    let installed = Arc::new(pdfcraft_fonts::installed::InstalledFonts::scan(&[fonts_dir]));
    assert!(installed.faces().len() >= 2, "expected Inter and JetBrains Mono scanned: {:?}", installed.faces());

    // Build a document with a sans-serif subset font that only encodes 'A', then type 'Aé'.
    // Automatically, UnknownSans would pick Inter (Sans); with preferred fallback "JetBrains Mono",
    // JetBrains Mono must be tried first.
    let subset_font = "/F2 << /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+UnknownSans /FirstChar 65 /LastChar 65 /Widths [600] /Encoding << /Type /Encoding /Differences [65 /A] >> >>";
    let mut doc = make_pdf(&["BT /F2 12 Tf 72 700 Td (A) Tj ET"], subset_font);

    let prev = crate::text::TEST_INSTALLED_FONTS.with(|f| f.replace(installed));
    let edit = with_fallback_font(Some("JetBrains Mono"), || rewrite_block(&mut doc, 0, 0, Some("Aé"), &BlockStyle::default()));
    crate::text::TEST_INSTALLED_FONTS.with(|f| *f.borrow_mut() = prev);

    let edit = edit.unwrap();
    assert!(
        edit.fonts.iter().any(|s| s.used.to_ascii_lowercase().contains("jetbrains")),
        "expected preferred fallback font JetBrains Mono to be chosen first, got: {:?}",
        edit.fonts
    );
}
