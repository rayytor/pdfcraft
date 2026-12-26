//! A paragraph made a list item (Dokuman: a bullet or number put at the start of its text) hangs:
//! the marker starts at the paragraph's left edge, and the rows that wrap are under its text.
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

/// A paragraph of three rows, the first indented by 18 points as a paragraph of a book is.
const CONTENT: &str = "BT /F1 10 Tf 12 TL 90 700 Td (The quick brown fox jumps over the lazy dog while the sun sets slowly behind the hills, and then) Tj -18 -12 Td (everybody goes home for a warm dinner with the family, and the dog sleeps by the old stove all night) Tj T* (Third row ends it.) Tj ET";

/// Where each row of the page's first paragraph starts, top first.
fn row_lefts(doc: &Document) -> Vec<f64> {
    let lines = text_lines(doc, 0).unwrap();
    let blocks = text_blocks(doc, 0).unwrap();
    blocks[0].rows.iter().map(|row| row.iter().map(|i| lines[*i].visible_left()).fold(f64::MAX, f64::min)).collect()
}

#[test]
fn a_bullet_put_at_the_start_hangs_the_rows_that_wrap() {
    for marker in ["\u{2022} ", "1. ", "12. "] {
        let mut doc = page(CONTENT);
        let text = text_blocks(&doc, 0).unwrap()[0].reflow_text.clone();
        assert_eq!(row_lefts(&doc), [90.0, 72.0, 72.0]);
        let style = BlockStyle { list_item: true, ..Default::default() };
        rewrite_block(&mut doc, 0, 0, Some(&format!("{marker}{text}")), &style).unwrap();
        let rows = row_lefts(&doc);
        assert!(rows.len() >= 3, "{rows:?}");
        // The marker starts at the paragraph's left edge, not at its first row's indent.
        assert!((rows[0] - 72.0).abs() < 0.1, "{marker:?}: {rows:?}");
        // The other rows are under the text after the marker: further in by its width, which is
        // that of the marker and a space.
        let width = rows[1] - rows[0];
        assert!(width > 4.0 && width < 20.0, "{marker:?}: {rows:?}");
        assert!(rows[1..].iter().all(|r| (r - rows[1]).abs() < 0.1), "{marker:?}: {rows:?}");
        let blocks = text_blocks(&doc, 0).unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].reflow_text, format!("{marker}{text}"));
    }
}

#[test]
fn without_the_list_item_flag_the_marker_hangs_nothing() {
    let mut doc = page(CONTENT);
    let text = text_blocks(&doc, 0).unwrap()[0].reflow_text.clone();
    rewrite_block(&mut doc, 0, 0, Some(&format!("\u{2022} {text}")), &BlockStyle::default()).unwrap();
    let rows = row_lefts(&doc);
    assert!((rows[0] - 90.0).abs() < 0.1 && rows[1..].iter().all(|r| (r - 72.0).abs() < 0.1), "{rows:?}");
}

#[test]
fn a_list_item_that_hangs_already_keeps_its_rows_when_typed_into() {
    let mut doc = page(CONTENT);
    let text = text_blocks(&doc, 0).unwrap()[0].reflow_text.clone();
    let style = BlockStyle { list_item: true, ..Default::default() };
    rewrite_block(&mut doc, 0, 0, Some(&format!("\u{2022} {text}")), &style).unwrap();
    let before = row_lefts(&doc);
    let text = text_blocks(&doc, 0).unwrap()[0].reflow_text.clone();
    rewrite_block(&mut doc, 0, 0, Some(&text.replacen("quick", "very quick", 1)), &style).unwrap();
    let after = row_lefts(&doc);
    assert_eq!(before.len(), after.len(), "{before:?} {after:?}");
    assert!(before.iter().zip(&after).all(|(a, b)| (a - b).abs() < 0.1), "{before:?} {after:?}");
}

#[test]
fn each_marked_line_of_a_draft_hangs_by_itself() {
    let mut doc = page(CONTENT);
    let text = text_blocks(&doc, 0).unwrap()[0].reflow_text.clone();
    let style = BlockStyle { list_item: true, paragraphs: true, ..Default::default() };
    let draft = format!("\u{2022} {text}\n2. {text}\nPlain line {text}");
    rewrite_block(&mut doc, 0, 0, Some(&draft), &style).unwrap();
    let blocks = text_blocks(&doc, 0).unwrap();
    let lines = text_lines(&doc, 0).unwrap();
    let lefts =
        |b: &TextBlock| -> Vec<f64> { b.rows.iter().map(|row| row.iter().map(|i| lines[*i].visible_left()).fold(f64::MAX, f64::min)).collect() };
    assert_eq!(blocks.len(), 3, "{:?}", blocks.iter().map(|b| &b.reflow_text).collect::<Vec<_>>());
    for b in &blocks[..2] {
        let rows = lefts(b);
        assert!(rows.len() >= 2 && (rows[1] - rows[0]) > 4.0, "{:?}: {rows:?}", b.reflow_text);
    }
    // The line without a marker is no list item: its other rows are not set in.
    let plain = lefts(&blocks[2]);
    assert!(plain[1..].iter().all(|r| *r <= plain[0] + 0.1), "{plain:?}");
}

fn page_with_symbol_bullets(content: &str) -> Document {
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R /F2 6 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!(
            "<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+NimbusRomNo9L-Regu /FirstChar 32 /LastChar 122 /Widths [{}] /Encoding /WinAnsiEncoding >>",
            vec!["500"; 91].join(" ")
        ),
        format!(
            "<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+Symbols /FirstChar 149 /LastChar 187 /Widths [{}] /Encoding /WinAnsiEncoding >>",
            vec!["350"; 39].join(" ")
        ),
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

/// A bullet is drawn in a font of its own (a symbol font, with no letters, in the books this is about). What is typed in a new item, after Enter
/// at the end of an item, is set in the item's text font (the page's own font here), not in the bullet's.
#[test]
fn text_typed_in_a_new_item_is_set_in_the_font_of_the_items_text() {
    let content = "BT /F2 10 Tf 72 700 Td (\\225) Tj /F1 10 Tf 12 0 Td ( First item of the list, with some words in it.) Tj ET \
                   BT /F2 10 Tf 72 600 Td (\\225) Tj /F1 10 Tf 12 0 Td ( Second item of the list.) Tj ET";
    let mut doc = page_with_symbol_bullets(content);
    let blocks = text_blocks(&doc, 0).unwrap();
    let first = blocks.iter().position(|b| b.editor_text.contains("First")).unwrap();
    let text = blocks[first].editor_text.clone();
    assert!(text.starts_with("\u{2022}"), "{text:?}");
    let style = BlockStyle { list_item: true, paragraphs: true, ..Default::default() };
    rewrite_block(&mut doc, 0, first, Some(&format!("{text}\n\u{2022} ")), &style).unwrap();
    let blocks = text_blocks(&doc, 0).unwrap();
    let new = blocks.iter().position(|b| b.editor_text.trim() == "\u{2022}").expect("the new item is a paragraph");
    rewrite_block(&mut doc, 0, new, Some("\u{2022} typed text here"), &style).unwrap();
    let blocks = text_blocks(&doc, 0).unwrap();
    let lines = text_lines(&doc, 0).unwrap();
    let typed = blocks.iter().find(|b| b.editor_text.contains("typed")).expect("the typed item");
    for i in &typed.lines {
        let l = &lines[*i];
        if l.text.chars().any(char::is_alphabetic) {
            assert!(l.base_font.contains("NimbusRomNo9L"), "{:?} is set in {}", l.text, l.base_font);
        }
    }
}

/// Where the letters of the item with `text` start.
fn text_left(doc: &Document, text: &str) -> f64 {
    let lines = text_lines(doc, 0).unwrap();
    lines.iter().find(|l| l.text.contains(text)).unwrap_or_else(|| panic!("no line with {text:?}")).visible_left()
}

/// An item whose bullet the page only places apart from its text (Dokuman: a lesson book, 9 pt with
/// no space drawn): a letter taken out of the text moved it towards the bullet, out of line with the
/// row below it. Again and again, and also once the row is read back from what the first edit wrote.
#[test]
fn an_item_keeps_the_gap_between_its_bullet_and_its_text() {
    let content = "BT /F2 10 Tf 72 700 Td (\\225) Tj /F1 10 Tf 12.7 0 Td (First item of the list, with metnin in it.) Tj ET \
                   BT /F2 10 Tf 72 680 Td (\\225) Tj /F1 10 Tf 12.7 0 Td (Second item of the list.) Tj ET";
    for list_item in [false, true] {
        let mut doc = page_with_symbol_bullets(content);
        let style = BlockStyle { list_item, push_below: true, ..Default::default() };
        for (from, to) in [("metnin", "menin"), ("menin", "in"), ("First", "irst"), ("irst item", "A first item")] {
            let blocks = text_blocks(&doc, 0).unwrap();
            let at = blocks.iter().position(|b| b.reflow_text.contains(from)).unwrap();
            assert!(blocks[at].reflow_text.contains('\u{2022}'), "{:?}", blocks[at].reflow_text);
            let draft = blocks[at].reflow_text.replacen(from, to, 1);
            rewrite_block(&mut doc, 0, at, Some(&draft), &style).unwrap();
            assert!((text_left(&doc, "of the list, with") - 84.7).abs() < 0.1, "{to:?}: {}", text_left(&doc, "of the list, with"));
            assert!((text_left(&doc, "Second") - 84.7).abs() < 0.1, "{to:?}: {}", text_left(&doc, "Second"));
            let text: String = text_blocks(&doc, 0).unwrap().iter().map(|b| b.reflow_text.clone() + "\n").collect();
            assert!(text.contains(to), "{text:?}");
        }
    }
}

/// A long item wraps in the room its gap leaves, not past the paragraph's right edge.
#[test]
fn an_item_with_a_wide_gap_wraps_at_the_edge() {
    let content = "BT /F2 10 Tf 72 700 Td (\\225) Tj /F1 10 Tf 12.7 0 Td (First item of the list, with some words) Tj 0 -12 Td (in its second row that is about as long.) Tj ET";
    let mut doc = page_with_symbol_bullets(content);
    let blocks = text_blocks(&doc, 0).unwrap();
    let at = blocks.iter().position(|b| b.reflow_text.contains("First")).unwrap();
    assert!(blocks[at].reflow_text.contains('\u{2022}'), "{:?}", blocks[at].reflow_text);
    let right = blocks[at].rect[2];
    let draft = blocks[at].reflow_text.replacen("item", "item typed into", 1);
    rewrite_block(&mut doc, 0, at, Some(&draft), &BlockStyle { push_below: true, ..Default::default() }).unwrap();
    assert!((text_left(&doc, "First") - 84.7).abs() < 0.1, "{}", text_left(&doc, "First"));
    let widest = text_lines(&doc, 0).unwrap().iter().filter_map(|l| l.ink.last().map(|b| b[2])).fold(0.0, f64::max);
    assert!(widest <= right + 0.6, "{widest} {right}");
}

/// A list as a lesson book sets it: items 19 points apart, each after a sign, the rows of one item 12, the last item's
/// second row read as a paragraph of its own, and the next items 17 points under it.
fn spaced_list() -> Document {
    let item = |y: f64, text: &str| format!("BT /F2 10 Tf 72 {y} Td (\\273) Tj /F1 10 Tf 12.7 0 Td ({text}) Tj ET ");
    let content = [
        item(700.0, "First item of the list."),
        item(681.0, "Second item of the list."),
        item(662.0, "Third item of the list, with a row full of words "),
        "BT /F1 10 Tf 84.7 650 Td (and one more row.) Tj ET ".into(),
        item(633.0, "Fourth item of the list."),
        item(614.0, "Fifth item of the list."),
    ];
    page_with_symbol_bullets(&content.concat())
}

/// The baseline of the page's row with `text` in it.
fn text_baseline(doc: &Document, text: &str) -> f64 {
    text_lines(doc, 0).unwrap().iter().find(|l| l.text.contains(text)).unwrap_or_else(|| panic!("no {text:?}")).baseline()[1]
}

fn at_paragraph(doc: &Document, text: &str) -> (usize, String) {
    let blocks = text_blocks(doc, 0).unwrap();
    let at = blocks.iter().position(|b| b.reflow_text.contains(text)).unwrap();
    (at, blocks[at].reflow_text.clone())
}

fn assert_places(doc: &Document, places: &[(&str, f64, f64)]) {
    for (text, left, baseline) in places {
        let (x, y) = (text_left(doc, text), text_baseline(doc, text));
        assert!((x - left).abs() < 0.2 && (y - baseline).abs() < 0.2, "{text:?} at {x:.2}, {y:.2}, not {left}, {baseline}");
    }
}

/// The third item joined with its second row, which the page has as a paragraph of its own
/// (Backspace at that row's start), `between` them.
fn joined(between: &str) -> Document {
    let mut doc = spaced_list();
    let ((kept, first), (gone, second)) = (at_paragraph(&doc, "Third"), at_paragraph(&doc, "one more row"));
    assert!(kept != gone && first.contains("Second"), "{:?}", text_blocks(&doc, 0).unwrap().iter().map(|b| &b.reflow_text).collect::<Vec<_>>());
    let style = BlockStyle { push_below: true, ..Default::default() };
    let text = format!("{}{between}{second}", first.trim_end());
    assert!(crate::text::rewrite_joined(&mut doc, 0, &[gone], kept, &text, &style).unwrap().is_some());
    doc
}

/// The row an item wraps onto stood under the bullet, as far down as a new item, over the item below.
#[test]
fn a_row_joined_to_an_item_stays_under_its_text_and_the_items_below_stay() {
    let below = [("First", 84.7, 700.0), ("Second", 84.7, 681.0), ("Third", 84.7, 662.0), ("Fourth", 84.7, 633.0), ("Fifth", 84.7, 614.0)];
    let doc = joined(" ");
    assert_places(&doc, &below);
    assert_places(&doc, &[("one more row", 84.7, 650.0)]);
    let doc = joined("");
    assert_places(&doc, &below);
    assert_places(&doc, &[("one more row", 84.7, 650.0)]);
}

/// Then joined with the item above, with its bullet or without: one item of two rows, and the items
/// below as far under it as before.
#[test]
fn an_item_joined_to_the_one_above_wraps_under_its_text() {
    let style = BlockStyle { push_below: true, ..Default::default() };
    for bullet in ["", "\u{bb} "] {
        let mut doc = joined(" ");
        let (at, text) = at_paragraph(&doc, "Third");
        let draft = text.replacen("\n\u{bb} Third", &format!("{bullet}Third"), 1);
        assert_ne!(draft, text);
        rewrite_block(&mut doc, 0, at, Some(&draft), &style).unwrap();
        assert_places(&doc, &[("Second", 84.7, 681.0), ("one more row", 84.7, 669.0), ("Fourth", 84.7, 652.0), ("Fifth", 84.7, 633.0)]);
        assert!((text_baseline(&doc, "Third") - 681.0).abs() < 0.2, "{bullet:?}");
    }
}

/// An item whose bullet is deleted moves to the bullet's place, both its rows.
#[test]
fn an_item_without_its_bullet_keeps_its_rows_in_line() {
    let mut doc = joined(" ");
    let (at, text) = at_paragraph(&doc, "Third");
    let draft = text.replacen("\u{bb} Third", "Third", 1);
    rewrite_block(&mut doc, 0, at, Some(&draft), &BlockStyle { push_below: true, ..Default::default() }).unwrap();
    assert_places(&doc, &[("Third", 72.0, 662.0), ("one more row", 72.0, 650.0), ("Fourth", 84.7, 633.0)]);
}

/// An item typed longer than its row goes on under its text, a row's step down, and moves the items
/// below by that step.
#[test]
fn an_item_typed_longer_wraps_at_the_rows_step() {
    let mut doc = spaced_list();
    let (at, text) = at_paragraph(&doc, "Second");
    let draft = text.replacen("Second item", "Second item typed longer than the row has room for, so that it wraps,", 1);
    rewrite_block(&mut doc, 0, at, Some(&draft), &BlockStyle { push_below: true, ..Default::default() }).unwrap();
    let rows: Vec<f64> = text_lines(&doc, 0).unwrap().iter().filter(|l| l.baseline()[1] < 680.5).map(|l| l.baseline()[1]).collect();
    let third = text_baseline(&doc, "Third");
    let wrapped = rows.iter().filter(|y| **y > third + 1.0).count();
    assert!(wrapped > 0, "{rows:?}");
    assert!((681.0 - 12.0 * wrapped as f64 - 19.0 - third).abs() < 0.2, "{rows:?} {third}");
    assert!((text_baseline(&doc, "Third") - text_baseline(&doc, "Fourth") - 29.0).abs() < 0.2);
}

/// A list as the lesson book of the user's recording sets it (Dokuman): each item after an arrow
/// drawn a little lower than the text, in a font of signs that has no name and no letters; the
/// second item has two rows.
fn arrow_list() -> Document {
    let item = |y: f64, text: &str| format!("BT /F2 10 Tf 72 {} Td <01> Tj ET BT /F1 10 Tf 91 {y} Td ({text}) Tj ET ", y - 1.3);
    let content = [
        item(700.0, "First item of the list."),
        item(680.0, "Second item of the list, with a row full of words"),
        "BT /F1 10 Tf 91 668 Td (and one more row.) Tj ET ".into(),
        item(648.0, "Third item of the list."),
        item(628.0, "Fourth item of the list."),
    ]
    .concat();
    let glyph = "1000 0 0 0 750 750 d1 0 0 750 750 re f";
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R /F2 6 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!(
            "<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+NimbusRomNo9L-Regu /FirstChar 32 /LastChar 122 /Widths [{}] /Encoding /WinAnsiEncoding >>",
            vec!["500"; 91].join(" ")
        ),
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 1 /LastChar 1 /Widths [1000] \
         /CharProcs << /uni27A1 7 0 R >> /Encoding << /Type /Encoding /Differences [1 /uni27A1] >> /Resources << >> >>"
            .into(),
        format!("<< /Length {} >>\nstream\n{glyph}\nendstream", glyph.len()),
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

/// Every arrow is drawn in the nameless font of signs, and every letter in the text's font.
fn assert_arrow_fonts(doc: &Document) {
    for l in text_lines(doc, 0).unwrap() {
        if l.text.contains('\u{27A1}') {
            assert!(l.base_font.is_empty(), "{:?} is set in {:?}", l.text, l.base_font);
        }
        if l.text.chars().any(char::is_alphabetic) {
            assert!(l.base_font.contains("NimbusRomNo9L"), "{:?} is set in {:?}", l.text, l.base_font);
        }
    }
}

#[test]
fn each_item_after_an_arrow_is_a_paragraph_with_the_rows_it_wraps_onto() {
    let texts: Vec<String> = text_blocks(&arrow_list(), 0).unwrap().iter().map(|b| b.reflow_text.trim().to_owned()).collect();
    assert_eq!(
        texts,
        [
            "\u{27A1} First item of the list.",
            "\u{27A1} Second item of the list, with a row full of words and one more row.",
            "\u{27A1} Third item of the list.",
            "\u{27A1} Fourth item of the list."
        ]
    );
}

/// Enter between the arrow and its text, twice, then a letter: the text keeps its font each time.
#[test]
fn enter_after_an_arrow_keeps_the_texts_font() {
    let style = BlockStyle { list_item: true, paragraphs: true, push_below: true, ..Default::default() };
    let mut doc = arrow_list();
    let (at, text) = at_paragraph(&doc, "Third");
    rewrite_block(&mut doc, 0, at, Some(&text.replacen("Third", "\nThird", 1)), &style).unwrap();
    assert_arrow_fonts(&doc);
    for typed in ["\n", "x"] {
        let (at, text) = at_paragraph(&doc, "Third");
        let edit = rewrite_block(&mut doc, 0, at, Some(&text.replacen("Third", &format!("{typed}Third"), 1)), &style).unwrap();
        assert!(edit.fonts.is_empty(), "{:?}", edit.fonts);
        assert_arrow_fonts(&doc);
    }
}

/// The next item, made with Enter at an item's end or inside it, has an arrow like the others.
#[test]
fn a_new_items_arrow_is_drawn_like_the_others() {
    let style = BlockStyle { list_item: true, paragraphs: true, push_below: true, ..Default::default() };
    for (from, to) in
        [("Third item of the list.", "Third item of the list.\n\u{27A1} "), ("Third item", "Third\n\u{27A1} item"), ("Third", "\n\u{27A1} Third")]
    {
        let mut doc = arrow_list();
        let (at, text) = at_paragraph(&doc, "Third");
        let edit = rewrite_block(&mut doc, 0, at, Some(&text.replacen(from, to, 1)), &style).unwrap();
        assert!(edit.fonts.is_empty(), "{:?}", edit.fonts);
        assert_arrow_fonts(&doc);
        let arrows = text_lines(&doc, 0).unwrap().iter().filter(|l| l.text.contains('\u{27A1}')).count();
        assert_eq!(arrows, 5);
        assert!((text_baseline(&doc, "Second") - 680.0).abs() < 0.2);
    }
}

/// Text typed in the new item stands as the other items' does: in their font, as far from the
/// arrow and as high beside it. The page draws the arrow a little lower than the text, so the space
/// after it is read back on its own, and the item as the arrow alone.
#[test]
fn text_typed_after_a_new_items_arrow_stands_as_the_other_items_does() {
    let style = BlockStyle { list_item: true, paragraphs: true, push_below: true, ..Default::default() };
    let mut doc = arrow_list();
    let (at, text) = at_paragraph(&doc, "Third");
    rewrite_block(&mut doc, 0, at, Some(&format!("{}\n\u{27A1} ", text.trim_end())), &style).unwrap();
    let new = text_blocks(&doc, 0).unwrap().iter().position(|b| b.reflow_text.trim() == "\u{27A1}").expect("the new item is a paragraph");
    for draft in ["\u{27A1} t", "\u{27A1} typed"] {
        let edit = rewrite_block(&mut doc, 0, new, Some(draft), &style).unwrap();
        assert!(edit.fonts.is_empty(), "{:?}", edit.fonts);
        assert_arrow_fonts(&doc);
    }
    assert!((text_left(&doc, "typed") - 91.0).abs() < 0.2, "{}", text_left(&doc, "typed"));
    let lines = text_lines(&doc, 0).unwrap();
    let arrow = lines[text_blocks(&doc, 0).unwrap()[new].lines[0]].baseline()[1];
    assert!((text_baseline(&doc, "typed") - arrow - 1.3).abs() < 0.1, "{} {arrow}", text_baseline(&doc, "typed"));
}
