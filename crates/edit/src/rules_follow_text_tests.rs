//! Underlines, strikethrough lines, superscripts and outlined letters stay with their words
//! through later edits.

use std::sync::Arc;

use pdfcraft_cos::Document;

use crate::added::Align;
use crate::text::{
    BlockStyle, RangeStyle, TextLine, TextRenderMode, TextScript, convert_text_to_outlines, join_text_blocks, page_drawings, push_to_next_page,
    remove_kerning, rewrite_block, split_text_block, text_blocks, text_lines,
};
use crate::{ArrangeOrder, ObjectKind, ObjectTarget, arrange_object, copy_objects, move_objects, paste_objects};

fn make_pdf(pages: &[&str]) -> Document {
    let count = pages.len();
    let kids: Vec<String> = (0..count).map(|i| format!("{} 0 R", 3 + i)).collect();
    let mut objs = vec!["<< /Type /Catalog /Pages 2 0 R >>".to_owned(), format!("<< /Type /Pages /Kids [{}] /Count {count} >>", kids.join(" "))];
    for i in 0..count {
        objs.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {} 0 R /Resources << /Font << /F1 {} 0 R >> >> >>",
            3 + count + i,
            3 + 2 * count
        ));
    }
    objs.extend(pages.iter().map(|body| format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len())));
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

fn reopen(doc: &Document) -> Document {
    Document::open(Arc::new(pdfcraft_cos::write_full(doc, &pdfcraft_cos::SaveOptions::default()).unwrap())).unwrap()
}

fn stream(doc: &Document) -> String {
    let p = pdfcraft_model::page(doc, 0).unwrap();
    crate::text::content_streams(doc, &p.dict).unwrap().into_iter().map(|s| String::from_utf8_lossy(&s.data).into_owned()).collect()
}

fn text(doc: &mut Document, block: usize, text: &str) {
    rewrite_block(doc, 0, block, Some(text), &BlockStyle::default()).unwrap();
}

fn find(doc: &Document, start: &str) -> usize {
    text_blocks(doc, 0).unwrap().iter().position(|b| b.text.starts_with(start)).unwrap_or_else(|| {
        panic!("no paragraph {start}: {:?}", text_blocks(doc, 0).unwrap().iter().map(|b| (b.text.clone(), b.rect)).collect::<Vec<_>>())
    })
}

/// `words` of paragraph 0 underlined (`under`) or struck through.
fn mark(doc: &mut Document, words: &str, under: bool) {
    let whole = text_blocks(doc, 0).unwrap()[0].editor_text.clone();
    let at = whole.find(words).unwrap();
    let start = whole[..at].chars().count();
    let range = start..start + words.chars().count();
    let range = if under {
        RangeStyle { range, underline: Some(true), ..Default::default() }
    } else {
        RangeStyle { range, strikethrough: Some(true), ..Default::default() }
    };
    rewrite_block(doc, 0, 0, Some(&whole), &BlockStyle { ranges: vec![range], ..Default::default() }).unwrap();
}

/// The text of the runs of `page` that are underlined and of those struck through, after checking
/// on the drawn shapes that each of these has one line where it belongs and that no other is left.
fn marked(doc: &Document, page: usize, others: usize) -> (Vec<String>, Vec<String>) {
    let lines = text_lines(doc, page).unwrap();
    let mut drawn: Vec<[f64; 4]> = crate::text::painted_paths(doc, page);
    let mut under = |l: &TextLine, up: f64| {
        let y = l.frame_origin().1 + up * l.size;
        let at =
            drawn.iter().position(|r| (r[1] - y).abs() < 0.05 && (r[3] - y).abs() < 0.05 && (r[0] - l.rect[0]).abs() < 1.0 && r[2] > l.rect[0] + 1.0);
        let r = drawn.remove(at.unwrap_or_else(|| panic!("no line at {y} for {:?} {:?}: {drawn:?}", l.text, l.rect)));
        assert!((r[2] - l.rect[2]).abs() < 4.0, "{:?}: the line ends at {} and the words at {}", l.text, r[2], l.rect[2]);
        l.text.trim().to_owned()
    };
    let underlined = lines.iter().filter(|l| l.underline).map(|l| under(l, -0.12)).collect();
    let struck = lines.iter().filter(|l| l.strikethrough).map(|l| under(l, 0.32)).collect();
    assert_eq!(drawn.len(), others, "lines left behind: {drawn:?}");
    (underlined, struck)
}

const ONE: &str = "BT /F1 12 Tf 72 700 Td (The quick brown fox jumps) Tj ET";
const TWO: &str = "BT /F1 12 Tf 72 700 Td (The quick brown fox jumps) Tj ET BT /F1 12 Tf 72 600 Td (Another paragraph) Tj ET";

fn none() -> (Vec<String>, Vec<String>) {
    (vec![], vec![])
}

fn words(under: &[&str], struck: &[&str]) -> (Vec<String>, Vec<String>) {
    let own = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect();
    (own(under), own(struck))
}

#[test]
fn a_line_says_its_underline_and_strikethrough_after_saving() {
    let mut doc = make_pdf(&[ONE]);
    assert_eq!(marked(&doc, 0, 0), none());
    mark(&mut doc, "brown", true);
    mark(&mut doc, "jumps", false);
    assert_eq!(marked(&doc, 0, 0), words(&["brown"], &["jumps"]));
    assert_eq!(marked(&reopen(&doc), 0, 0), words(&["brown"], &["jumps"]));
}

#[test]
fn words_typed_in_front_take_the_lines_along() {
    let mut doc = make_pdf(&[ONE]);
    mark(&mut doc, "brown", true);
    mark(&mut doc, "brown", false);
    let before = text_lines(&doc, 0).unwrap().iter().find(|l| l.underline).unwrap().rect[0];
    let mut doc = reopen(&doc);
    text(&mut doc, 0, "Look: The quick brown fox jumps");
    assert_eq!(marked(&reopen(&doc), 0, 0), words(&["brown"], &["brown"]));
    assert!(text_lines(&doc, 0).unwrap().iter().find(|l| l.underline).unwrap().rect[0] > before + 20.0);
    text(&mut doc, 0, "The quick fox jumps");
    assert_eq!(marked(&doc, 0, 0), none(), "the underlined word was deleted");
}

#[test]
fn a_whole_underlined_paragraph_stays_underlined_and_wraps() {
    let mut doc = make_pdf(&[ONE]);
    rewrite_block(&mut doc, 0, 0, None, &BlockStyle { underline: Some(true), strikethrough: Some(true), ..Default::default() }).unwrap();
    let whole = "The quick brown fox jumps";
    assert_eq!(marked(&doc, 0, 0), words(&[whole], &[whole]));
    let mut doc = reopen(&doc);
    rewrite_block(&mut doc, 0, 0, Some("The quick brown fox jumps over"), &BlockStyle { width: Some(90.0), ..Default::default() }).unwrap();
    let (under, struck) = marked(&reopen(&doc), 0, 0);
    assert!(under.len() >= 2, "{under:?}");
    assert_eq!(under.join(" "), "The quick brown fox jumps over");
    assert_eq!(under, struck);
}

#[test]
fn an_underlined_phrase_wraps_over_two_rows_and_back() {
    let mut doc = make_pdf(&[ONE]);
    mark(&mut doc, "quick brown fox", true);
    rewrite_block(&mut doc, 0, 0, None, &BlockStyle { width: Some(95.0), ..Default::default() }).unwrap();
    let mut doc = reopen(&doc);
    let (under, _) = marked(&doc, 0, 0);
    assert_eq!(under.len(), 2, "{under:?}");
    assert_eq!(under.join(" "), "quick brown fox");
    rewrite_block(&mut doc, 0, 0, None, &BlockStyle { width: Some(400.0), ..Default::default() }).unwrap();
    assert_eq!(marked(&doc, 0, 0).0.join(" "), "quick brown fox");
}

#[test]
fn false_takes_the_lines_off() {
    let mut doc = make_pdf(&[ONE]);
    mark(&mut doc, "quick brown", true);
    mark(&mut doc, "fox", false);
    let mut part = doc.clone();
    let off = RangeStyle { range: 4..9, underline: Some(false), ..Default::default() };
    rewrite_block(&mut part, 0, 0, Some("The quick brown fox jumps"), &BlockStyle { ranges: vec![off], ..Default::default() }).unwrap();
    assert_eq!(marked(&part, 0, 0), words(&["brown"], &["fox"]));
    rewrite_block(&mut doc, 0, 0, None, &BlockStyle { underline: Some(false), ..Default::default() }).unwrap();
    assert_eq!(marked(&doc, 0, 0), words(&[], &["fox"]));
    rewrite_block(&mut doc, 0, 0, None, &BlockStyle { strikethrough: Some(false), ..Default::default() }).unwrap();
    assert_eq!(marked(&doc, 0, 0), none());
    assert!(!stream(&doc).contains("PCRule"));
}

#[test]
fn offset_width_rotation_and_alignment_carry_the_lines() {
    let whole = "The quick brown fox jumps";
    for style in [
        BlockStyle { offset: Some([30.0, -40.0]), ..Default::default() },
        BlockStyle { width: Some(120.0), ..Default::default() },
        BlockStyle { size: Some(20.0), ..Default::default() },
        BlockStyle { align: Some(Align::Right), width: Some(300.0), ..Default::default() },
        BlockStyle { align: Some(Align::Justify), width: Some(120.0), ..Default::default() },
        BlockStyle { bold: Some(true), ..Default::default() },
        BlockStyle { color: Some([1.0, 0.0, 0.0]), ..Default::default() },
    ] {
        let mut doc = make_pdf(&[ONE]);
        mark(&mut doc, "brown", true);
        rewrite_block(&mut doc, 0, 0, None, &style).unwrap();
        assert_eq!(marked(&reopen(&doc), 0, 0), words(&["brown"], &[]), "{style:?}");
        assert_eq!(text_blocks(&doc, 0).unwrap()[0].text.split_whitespace().collect::<Vec<_>>().join(" "), whole);
    }
    let mut doc = make_pdf(&[ONE]);
    rewrite_block(&mut doc, 0, 0, None, &BlockStyle { underline: Some(true), ..Default::default() }).unwrap();
    rewrite_block(&mut doc, 0, 0, None, &BlockStyle { rotation: Some(30.0), ..Default::default() }).unwrap();
    let turned = reopen(&doc);
    assert!(text_lines(&turned, 0).unwrap().iter().all(|l| l.underline));
    let drawn = page_drawings(&turned, 0).unwrap();
    assert_eq!(drawn.len(), 1);
    let r = drawn[0].rect;
    assert!(((r[3] - r[1]) / (r[2] - r[0]) - 30_f64.to_radians().tan()).abs() < 0.01, "{r:?}");
}

#[test]
fn moving_a_paragraph_moves_its_lines_and_deleting_it_takes_them() {
    let mut doc = make_pdf(&[TWO]);
    mark(&mut doc, "brown", true);
    mark(&mut doc, "jumps", false);
    let before: Vec<[f64; 4]> = page_drawings(&doc, 0).unwrap().iter().map(|d| d.rect).collect();
    let target = ObjectTarget { kind: ObjectKind::Text, index: find(&doc, "The quick") };
    move_objects(&mut doc, 0, &[target], [25.0, -40.0]).unwrap();
    let mut doc = reopen(&doc);
    assert_eq!(marked(&doc, 0, 0), words(&["brown"], &["jumps"]));
    for (a, b) in before.iter().zip(page_drawings(&doc, 0).unwrap()) {
        assert!((b.rect[0] - a[0] - 25.0).abs() < 0.01 && (b.rect[1] - a[1] + 40.0).abs() < 0.01, "{a:?} {b:?}");
    }
    // A moved paragraph's lines still follow its words.
    let at = find(&doc, "The quick");
    let y = text_lines(&doc, 0).unwrap().iter().find(|l| l.underline).unwrap().frame_origin().1;
    text(&mut doc, at, "So The quick brown fox jumps");
    assert_eq!(marked(&doc, 0, 0), words(&["brown"], &["jumps"]));
    assert!((text_lines(&doc, 0).unwrap().iter().find(|l| l.underline).unwrap().frame_origin().1 - y).abs() < 0.01);
    let at = find(&doc, "So The quick");
    text(&mut doc, at, "");
    assert_eq!(marked(&doc, 0, 0), none());
    assert_eq!(text_blocks(&doc, 0).unwrap().len(), 1);
}

#[test]
fn lines_move_right_under_a_scaled_page() {
    let mut doc = make_pdf(&["q 2 0 0 2 10 20 cm BT /F1 6 Tf 72 300 Td (The quick brown fox jumps) Tj ET Q"]);
    mark(&mut doc, "brown", true);
    assert_eq!(marked(&doc, 0, 0), words(&["brown"], &[]));
    move_objects(&mut doc, 0, &[ObjectTarget { kind: ObjectKind::Text, index: 0 }], [25.0, -40.0]).unwrap();
    assert_eq!(marked(&reopen(&doc), 0, 0), words(&["brown"], &[]));
}

#[test]
fn copying_and_arranging_keep_the_lines() {
    let mut doc = make_pdf(&[ONE]);
    mark(&mut doc, "brown", true);
    let target = ObjectTarget { kind: ObjectKind::Text, index: 0 };
    let copied = copy_objects(&doc, 0, &[target]).unwrap();
    paste_objects(&mut doc, 0, &copied, [0.0, -100.0]).unwrap();
    assert_eq!(marked(&reopen(&doc), 0, 0), words(&["brown", "brown"], &[]));
    arrange_object(&mut doc, 0, target, ArrangeOrder::BringToFront).unwrap();
    assert_eq!(marked(&reopen(&doc), 0, 0), words(&["brown", "brown"], &[]));
    text(&mut doc, 0, "");
    assert_eq!(marked(&doc, 0, 0), words(&["brown"], &[]));
}

#[test]
fn joining_and_splitting_keep_the_lines() {
    let mut doc = make_pdf(&[TWO]);
    mark(&mut doc, "brown", true);
    let mut split = doc.clone();
    split_text_block(&mut split, 0, 0, 10).unwrap();
    assert_eq!(marked(&reopen(&split), 0, 0), words(&["brown"], &[]));
    assert_eq!(text_blocks(&split, 0).unwrap().len(), 3);
    join_text_blocks(&mut doc, 0, &[0, 1]).unwrap();
    assert_eq!(marked(&reopen(&doc), 0, 0), words(&["brown"], &[]));
}

#[test]
fn removing_kerning_keeps_the_lines_under_the_words() {
    let mut doc = make_pdf(&["BT /F1 12 Tf 72 700 Td [(T) 120 (he quick br) -300 (own fox)] TJ ET"]);
    rewrite_block(&mut doc, 0, 0, None, &BlockStyle { underline: Some(true), ..Default::default() }).unwrap();
    remove_kerning(&mut doc, 0, 0).unwrap();
    let (under, _) = marked(&reopen(&doc), 0, 0);
    assert_eq!(under.len(), 1);
}

#[test]
fn outlines_keep_the_line_as_a_drawing() {
    let mut doc = make_pdf(&[ONE]);
    mark(&mut doc, "brown", true);
    let line = crate::text::painted_paths(&doc, 0)[0];
    convert_text_to_outlines(&mut doc, 0, 0).unwrap();
    assert!(crate::text::painted_paths(&doc, 0).contains(&line));
    assert!(text_lines(&doc, 0).unwrap().is_empty());
}

#[test]
fn rows_that_make_room_for_a_picture_take_their_lines() {
    let body = "BT /F1 12 Tf 14 TL 72 700 Td (First row of the text) Tj T* (Second row of the text) Tj T* (Third row of the text) Tj ET";
    let mut doc = make_pdf(&[body]);
    rewrite_block(&mut doc, 0, 0, None, &BlockStyle { underline: Some(true), ..Default::default() }).unwrap();
    let rows = marked(&doc, 0, 0);
    let lowest = |doc: &Document| text_lines(doc, 0).unwrap().iter().map(|l| l.frame_origin().1).fold(f64::INFINITY, f64::min);
    let before = lowest(&doc);
    crate::text::make_room(&mut doc, 0, &[[60.0, 640.0, 260.0, 694.0]]).unwrap();
    let mut doc = reopen(&doc);
    assert!(lowest(&doc) < before - 20.0, "{before} {}", lowest(&doc));
    assert_eq!(marked(&doc, 0, 0), rows);
    // Room is made the same way a second time: the lines are no drawings in the way.
    crate::text::make_room(&mut doc, 0, &[[60.0, 560.0, 260.0, 694.0]]).unwrap();
    assert_eq!(marked(&reopen(&doc), 0, 0), rows);
}

#[test]
fn text_pushed_down_takes_its_lines() {
    let body = "BT /F1 12 Tf 14 TL 72 700 Td (Growing paragraph here) Tj ET BT /F1 12 Tf 72 670 Td (Lower text stays marked) Tj ET";
    let mut doc = make_pdf(&[body]);
    let at = find(&doc, "Lower");
    rewrite_block(&mut doc, 0, at, None, &BlockStyle { underline: Some(true), ..Default::default() }).unwrap();
    let before = text_lines(&doc, 0).unwrap().iter().find(|l| l.underline).unwrap().frame_origin().1;
    let grow = BlockStyle { push_below: true, width: Some(130.0), ..Default::default() };
    let at = find(&doc, "Growing");
    rewrite_block(&mut doc, 0, at, Some("Growing paragraph here that runs on and on over rows"), &grow).unwrap();
    assert_eq!(marked(&reopen(&doc), 0, 0), words(&["Lower text stays marked"], &[]));
    let after = text_lines(&doc, 0).unwrap().iter().find(|l| l.underline).unwrap().frame_origin().1;
    assert!(after < before - 10.0, "{before} {after}");
}

#[test]
fn text_moved_to_the_next_page_and_back_takes_its_lines() {
    let line = |y: u32, text: &str| format!("BT /F1 12 Tf 72 {y} Td ({text}) Tj ET ");
    let first = line(740, "Opening words") + &line(400, "Middle words") + &line(20, "Lowest words");
    // The third page is full: a page is filled only as low as those around it go.
    let (second, third) = (line(740, "Second page"), line(740, "Third page") + &line(60, "Third page last"));
    let mut doc = make_pdf(&[&first, &second, &third]);
    let last = find(&doc, "Lowest");
    rewrite_block(&mut doc, 0, last, None, &BlockStyle { underline: Some(true), ..Default::default() }).unwrap();
    assert!(push_to_next_page(&mut doc, 0).unwrap());
    let mut doc = reopen(&doc);
    assert_eq!(marked(&doc, 0, 0), none());
    assert_eq!(marked(&doc, 1, 0), words(&["Lowest words"], &[]));
    // There is room under the middle words: it comes back, with its line.
    assert!(crate::text::pull_from_next_page(&mut doc, 0).unwrap());
    let doc = reopen(&doc);
    assert_eq!(marked(&doc, 0, 0), words(&["Lowest words"], &[]));
    assert_eq!(marked(&doc, 1, 0), none());
}

#[test]
fn a_paragraph_split_by_the_page_end_takes_each_rows_line_along() {
    let long = |n: usize| -> String {
        let rows: String = (0..n).map(|i| format!("(Row {i} of one long paragraph of text) Tj T* ")).collect();
        format!("BT /F1 12 Tf 14 TL 72 120 Td {rows} ET BT /F1 12 Tf 72 700 Td (Top) Tj ET")
    };
    let mut doc = make_pdf(&[&long(7), "BT /F1 12 Tf 72 700 Td (Next page) Tj ET", "BT /F1 12 Tf 72 700 Td (Last page) Tj ET"]);
    let at = find(&doc, "Row 0");
    rewrite_block(&mut doc, 0, at, None, &BlockStyle { underline: Some(true), ..Default::default() }).unwrap();
    let all = marked(&doc, 0, 0).0.len();
    assert_eq!(all, 7);
    assert!(push_to_next_page(&mut doc, 0).unwrap());
    let doc = reopen(&doc);
    let (here, there) = (marked(&doc, 0, 0).0.len(), marked(&doc, 1, 0).0.len());
    assert!(here > 0 && there > 0 && here + there == all, "{here} {there}");
}

#[test]
fn a_table_rule_is_not_an_underline() {
    for rule in [
        // A rule of a table just under the text, as long as the text or longer, thin or not.
        "0.5 w 72 698 m 300 698 l S",
        "0.72 w 72 698.56 m 300 698.56 l S",
        "0.5 w 72 698.56 m 208.06 698.56 l S",
        "0.72 w 72 697 m 208.06 697 l S",
        "1 0 0 RG 0.72 w 72 698.56 m 208.06 698.56 l S",
    ] {
        let mut doc = make_pdf(&[&format!("{ONE} {rule}")]);
        assert_eq!(marked(&doc, 0, 1), none(), "{rule}");
        let before = page_drawings(&doc, 0).unwrap();
        text(&mut doc, 0, "So The quick brown fox jumps");
        assert_eq!(marked(&doc, 0, 1), none(), "{rule}");
        assert_eq!(page_drawings(&doc, 0).unwrap(), before, "{rule}");
        text(&mut doc, 0, "");
        assert_eq!(page_drawings(&doc, 0).unwrap(), before, "{rule}");
        // Beside a real underline, the rule stays and the underline goes.
        let mut doc = make_pdf(&[&format!("{ONE} {rule}")]);
        mark(&mut doc, "brown", true);
        assert_eq!(marked(&doc, 0, 1), words(&["brown"], &[]), "{rule}");
        text(&mut doc, 0, "");
        assert_eq!(page_drawings(&doc, 0).unwrap(), before, "{rule}");
    }
}

#[test]
fn an_underline_an_earlier_version_drew_is_known() {
    // What v0.21.1-dokuman.32 wrote for a whole paragraph of two rows and for one word.
    let width = text_lines(&make_pdf(&[ONE]), 0).unwrap()[0].rect[2] - 72.0;
    let old =
        format!("q BT /F1 12 Tf 1 0 0 1 72 700 Tm (The quick brown fox jumps) Tj ET q 1 0 0 1 72 700 cm 0 G 0.72 w 0 -1.44 m {width} -1.44 l S Q Q");
    let mut doc = make_pdf(&[&old]);
    assert_eq!(marked(&doc, 0, 0), words(&["The quick brown fox jumps"], &[]));
    text(&mut doc, 0, "So The quick brown fox jumps");
    assert_eq!(marked(&reopen(&doc), 0, 0), words(&["So The quick brown fox jumps"], &[]));
}

#[test]
fn pages_without_lines_or_scripts_get_no_marks() {
    let mut doc = make_pdf(&[ONE]);
    text(&mut doc, 0, "So The quick brown fox jumps");
    let range = RangeStyle { range: 3..6, color: Some([1.0, 0.0, 0.0]), ..Default::default() };
    rewrite_block(&mut doc, 0, 0, Some("So The quick brown fox jumps"), &BlockStyle { ranges: vec![range], ..Default::default() }).unwrap();
    assert!(!stream(&doc).contains("/PC"), "{}", stream(&doc));
}

fn scripts(doc: &Document) -> Vec<(String, TextScript, f64, f64)> {
    let lines = text_lines(doc, 0).unwrap();
    lines
        .iter()
        .map(|l| (l.text.trim().to_owned(), l.script, (l.size * 100.0).round() / 100.0, (l.frame_origin().1 * 100.0).round() / 100.0))
        .collect()
}

#[test]
fn a_superscript_survives_rewrites_moves_and_saving() {
    for script in [TextScript::Superscript, TextScript::Subscript] {
        let mut doc = make_pdf(&["BT /F1 10 Tf 72 700 Td (E=mc2 and more) Tj ET"]);
        let two = RangeStyle { range: 4..5, script: Some(script), ..Default::default() };
        rewrite_block(&mut doc, 0, 0, Some("E=mc2 and more"), &BlockStyle { ranges: vec![two], ..Default::default() }).unwrap();
        let find_two = |doc: &Document| scripts(doc).into_iter().find(|s| s.0 == "2").unwrap_or_else(|| panic!("{:?}", scripts(doc)));
        let set = find_two(&doc);
        assert_eq!((set.1, set.2), (script, 6.2));
        assert!(scripts(&doc).iter().filter(|s| s.0 != "2").all(|s| s.1 == TextScript::Normal));
        let mut doc = reopen(&doc);
        text(&mut doc, 0, "So E=mc2 and more");
        assert_eq!(find_two(&doc), set);
        move_objects(&mut doc, 0, &[ObjectTarget { kind: ObjectKind::Text, index: 0 }], [0.0, -50.0]).unwrap();
        let mut doc = reopen(&doc);
        let moved = find_two(&doc);
        assert_eq!((moved.1, moved.2), (script, 6.2));
        text(&mut doc, 0, "And so E=mc2 and more");
        assert_eq!(find_two(&doc), moved);
        // Asked for again nothing changes; taken off, the text is as before.
        let range = |script| RangeStyle { range: 11..12, script: Some(script), ..Default::default() };
        rewrite_block(&mut doc, 0, 0, Some("And so E=mc2 and more"), &BlockStyle { ranges: vec![range(script)], ..Default::default() }).unwrap();
        assert_eq!(find_two(&doc), moved, "asked for twice");
        rewrite_block(&mut doc, 0, 0, Some("And so E=mc2 and more"), &BlockStyle { ranges: vec![range(TextScript::Normal)], ..Default::default() })
            .unwrap();
        let all = scripts(&reopen(&doc));
        assert!(all.iter().all(|s| s.1 == TextScript::Normal && (s.2 - 10.0).abs() < 0.02 && (s.3 - 650.0).abs() < 0.02), "{all:?}");
    }
}

#[test]
fn an_underlined_superscript_keeps_both() {
    let mut doc = make_pdf(&["BT /F1 10 Tf 72 700 Td (E=mc2 and more) Tj ET"]);
    let two = RangeStyle { range: 4..5, script: Some(TextScript::Superscript), underline: Some(true), ..Default::default() };
    rewrite_block(&mut doc, 0, 0, Some("E=mc2 and more"), &BlockStyle { ranges: vec![two], ..Default::default() }).unwrap();
    for _ in 0..2 {
        let lines = text_lines(&doc, 0).unwrap();
        let l = lines.iter().find(|l| l.underline).unwrap();
        assert_eq!((l.text.trim(), l.script), ("2", TextScript::Superscript));
        // The line is right under the raised letter.
        let at = page_drawings(&doc, 0).unwrap();
        assert_eq!(at.len(), 1);
        text(&mut doc, 0, "So E=mc2 and more");
        doc = reopen(&doc);
    }
}

#[test]
fn a_whole_superscript_paragraph_stays_one() {
    let mut doc = make_pdf(&["BT /F1 10 Tf 72 700 Td (Footnote) Tj ET"]);
    let set = |script| BlockStyle { script: Some(script), ..Default::default() };
    rewrite_block(&mut doc, 0, 0, None, &set(TextScript::Superscript)).unwrap();
    let was = scripts(&doc);
    assert_eq!((was[0].1, was[0].2), (TextScript::Superscript, 6.2));
    text(&mut doc, 0, "Footnotes");
    let now = scripts(&reopen(&doc));
    assert_eq!((now[0].1, now[0].2, now[0].3), (was[0].1, was[0].2, was[0].3));
    rewrite_block(&mut doc, 0, 0, None, &set(TextScript::Superscript)).unwrap();
    assert_eq!(scripts(&doc), now);
    rewrite_block(&mut doc, 0, 0, None, &set(TextScript::Normal)).unwrap();
    let plain = scripts(&doc);
    assert_eq!((plain[0].1, plain[0].2, plain[0].3), (TextScript::Normal, 10.0, 700.0));
}

#[test]
fn a_style_on_a_superscript_leaves_it_raised() {
    let mut doc = make_pdf(&["BT /F1 10 Tf 72 700 Td (E=mc2 and more) Tj ET"]);
    let whole = Some("E=mc2 and more");
    let two = |r: RangeStyle| BlockStyle { ranges: vec![RangeStyle { range: 4..5, ..r }], ..Default::default() };
    rewrite_block(&mut doc, 0, 0, whole, &two(RangeStyle { script: Some(TextScript::Superscript), ..Default::default() })).unwrap();
    let was: Vec<_> = scripts(&doc).into_iter().filter(|s| s.0 == "2").collect();
    for style in [RangeStyle { color: Some([1.0, 0.0, 0.0]), ..Default::default() }, RangeStyle { underline: Some(true), ..Default::default() }] {
        rewrite_block(&mut doc, 0, 0, whole, &two(style)).unwrap();
        assert_eq!(scripts(&doc).into_iter().filter(|s| s.0 == "2").collect::<Vec<_>>(), was);
    }
    assert_eq!(marked(&doc, 0, 0), words(&["2"], &[]));
    // From superscript to subscript: as if it had never been raised.
    rewrite_block(&mut doc, 0, 0, whole, &two(RangeStyle { script: Some(TextScript::Subscript), ..Default::default() })).unwrap();
    let low: Vec<_> = scripts(&doc).into_iter().filter(|s| s.0 == "2").collect();
    assert_eq!(low, [("2".to_owned(), TextScript::Subscript, 6.2, 698.2)]);
    assert_eq!(marked(&doc, 0, 0), words(&["2"], &[]));
}

#[test]
fn a_whole_superscript_row_is_taken_down_by_a_range() {
    let mut doc = make_pdf(&["BT /F1 10 Tf 72 700 Td (Footnote) Tj ET"]);
    rewrite_block(&mut doc, 0, 0, None, &BlockStyle { script: Some(TextScript::Superscript), ..Default::default() }).unwrap();
    let range = RangeStyle { range: 0..8, script: Some(TextScript::Normal), ..Default::default() };
    rewrite_block(&mut doc, 0, 0, Some("Footnote"), &BlockStyle { ranges: vec![range], ..Default::default() }).unwrap();
    assert_eq!(scripts(&doc), [("Footnote".to_owned(), TextScript::Normal, 10.0, 700.0)]);
}

#[test]
fn outlined_letters_survive_a_rewrite() {
    for mode in [TextRenderMode::Stroke, TextRenderMode::FillStroke] {
        let mut doc = make_pdf(&[ONE]);
        let range = RangeStyle { range: 10..15, render_mode: Some(mode), ..Default::default() };
        rewrite_block(&mut doc, 0, 0, Some("The quick brown fox jumps"), &BlockStyle { ranges: vec![range], ..Default::default() }).unwrap();
        let mut doc = reopen(&doc);
        text(&mut doc, 0, "So The quick brown fox jumps");
        let lines = text_lines(&reopen(&doc), 0).unwrap();
        let outlined: Vec<(&str, TextRenderMode)> =
            lines.iter().filter(|l| l.render_mode != TextRenderMode::Fill).map(|l| (l.text.trim(), l.render_mode)).collect();
        assert_eq!(outlined, [("brown", mode)]);
        let mut whole = make_pdf(&[ONE]);
        rewrite_block(&mut whole, 0, 0, None, &BlockStyle { render_mode: Some(mode), ..Default::default() }).unwrap();
        text(&mut whole, 0, "So The quick brown fox jumps");
        assert!(text_lines(&whole, 0).unwrap().iter().all(|l| l.render_mode == mode));
    }
}

#[test]
fn a_superscript_space_does_not_split_its_paragraph() {
    let mut doc = make_pdf(&[""]);
    let style = BlockStyle {
        size: Some(13.0),
        ranges: vec![
            RangeStyle { range: 8..13, strikethrough: Some(true), ..Default::default() },
            RangeStyle { range: 14..15, script: Some(TextScript::Superscript), ..Default::default() },
        ],
        ..Default::default()
    };
    let whole = "Dokuman draft2 rich text creation works immediately.";
    crate::text::create_text_block(&mut doc, 0, [72.0, 600.0, 540.0, 720.0], whole, &style).unwrap();
    let blocks: Vec<String> = text_blocks(&doc, 0).unwrap().into_iter().map(|b| b.text).collect();
    let runs: Vec<_> = text_lines(&doc, 0).unwrap().into_iter().map(|l| (l.text.clone(), l.rect, l.script, l.strikethrough)).collect();
    assert_eq!(blocks, [whole], "{runs:?}\n{}", stream(&doc));
}

#[test]
fn part_of_a_word_marked_stays_in_its_paragraph() {
    let whole = "The quick brown2 fox jumps";
    let part = |r: RangeStyle| BlockStyle { ranges: vec![RangeStyle { range: 10..15, ..r }], ..Default::default() };
    for style in [
        RangeStyle { underline: Some(true), ..Default::default() },
        RangeStyle { strikethrough: Some(true), ..Default::default() },
        RangeStyle { render_mode: Some(TextRenderMode::Stroke), ..Default::default() },
        RangeStyle { script: Some(TextScript::Superscript), ..Default::default() },
    ] {
        let mut doc = make_pdf(&[&format!("BT /F1 12 Tf 72 700 Td ({whole}) Tj ET")]);
        rewrite_block(&mut doc, 0, 0, Some(whole), &part(style.clone())).unwrap();
        let blocks = text_blocks(&reopen(&doc), 0).unwrap();
        assert_eq!(blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), [whole], "{style:?}");
        text(&mut doc, 0, &format!("So {whole}"));
        let lines = text_lines(&doc, 0).unwrap();
        let run = lines.iter().find(|l| l.text.trim() == "brown").unwrap();
        assert_eq!(run.underline, style.underline == Some(true));
        assert_eq!(run.strikethrough, style.strikethrough == Some(true));
        assert_eq!(run.script, style.script.unwrap_or_default());
        assert_eq!(run.render_mode, style.render_mode.unwrap_or_default());
    }
}

/// A paragraph underlined and back again and again (Dokuman: Ctrl+A, then Ctrl+U pressed over
/// and over) leaves the page as it left it the first time: the rows each rewrite dropped took their
/// groups, text objects and markers along. Every toggle made the page's content longer, and each
/// later edit slower, and the wrap markers of the dropped rows were read with the rewritten
/// paragraph's first row.
#[test]
fn toggling_an_underline_again_and_again_does_not_grow_the_page() {
    const WRAPPED: &str = "BT /F1 12 Tf 72 700 Td (A heading) Tj ET BT /F1 12 Tf 72 660 Td (The quick brown fox jumps over the lazy dog and runs far away into the woods) Tj ET";
    let mut doc = make_pdf(&[WRAPPED]);
    let at = find(&doc, "The quick");
    rewrite_block(&mut doc, 0, at, None, &BlockStyle { width: Some(200.0), ..Default::default() }).unwrap();
    let mut lengths = Vec::new();
    for k in 0..8 {
        let at = find(&doc, "The quick");
        let whole = text_blocks(&doc, 0).unwrap()[at].editor_text.clone();
        let range = RangeStyle { range: 0..whole.len(), underline: Some(k % 2 == 0), ..Default::default() };
        let style = BlockStyle { ranges: vec![range], push_below: true, list_item: true, ..Default::default() };
        rewrite_block(&mut doc, 0, at, Some(&whole), &style).unwrap();
        lengths.push(stream(&doc).len());
        let blocks = text_blocks(&doc, 0).unwrap();
        assert_eq!(blocks.len(), 2, "{:?}", blocks.iter().map(|b| b.text.clone()).collect::<Vec<_>>());
        assert_eq!(blocks[0].text, "A heading");
    }
    assert_eq!(lengths[2..4], lengths[6..8], "{lengths:?}");
}
