//! Text making room for a picture (Dokuman's Reflow, `text/wrap.rs`): the rows a picture covers
//! and what lies under them in their column move down below it, nothing else moves, the text
//! stays whole, and putting the page's layout back returns every letter to where it was.

use super::*;

/// A 600 × 800 page showing `content` with font `/T1`, every glyph half an em wide.
fn page(content: &str) -> Document {
    page_with(content, None)
}

/// [`page`], with a second content stream after `content` tagged as an added item, drawing `added`.
fn page_with(content: &str, added: Option<&str>) -> Document {
    let widths = vec!["500"; 91].join(" ");
    let contents = if added.is_some() { "[4 0 R 6 0 R]" } else { "4 0 R" };
    let mut objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents {contents} /Resources << /Font << /T1 5 0 R >> >> >>"),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!(
            "<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+Times /FirstChar 32 /LastChar 122 /Widths [{widths}] /Encoding /WinAnsiEncoding >>"
        ),
    ];
    if let Some(added) = added {
        objs.push(format!("<< /PCMark /Added /Length {} >>\nstream\n{added}\nendstream", added.len()));
    }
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

/// Rows of text at `x`, 12 pt apart from `top` down.
fn rows(x: f64, top: f64, rows: &[&str]) -> String {
    let mut s = String::from("BT /T1 10 Tf");
    for (i, row) in rows.iter().enumerate() {
        s.push_str(&format!(" 1 0 0 1 {x} {} Tm ({row}) Tj", top - 12.0 * i as f64));
    }
    s.push_str(" ET\n");
    s
}

const FIRST: [&str; 5] = ["aaaa bbbb cccc dddd", "eeee ffff gggg hhhh", "iiii jjjj kkkk llll", "mmmm nnnn oooo pppp", "qqqq rrrr ssss"];
const SECOND: [&str; 3] = ["tttt uuuu vvvv wwww", "xxxx yyyy zzzz aaab", "bbbc cccd"];

/// The visible lines as (text, box).
fn shown(doc: &Document) -> Vec<(String, [f64; 4])> {
    text::text_lines(doc, 0).unwrap().into_iter().filter(|l| !l.text.trim().is_empty()).map(|l| (l.text.trim().to_owned(), l.rect)).collect()
}

fn line<'a>(lines: &'a [(String, [f64; 4])], text: &str) -> &'a [f64; 4] {
    &lines.iter().find(|(t, _)| t == text).unwrap_or_else(|| panic!("{text:?} is gone: {lines:?}")).1
}

fn under(rect: [f64; 4], picture: [f64; 4]) -> bool {
    rect[0].max(picture[0]) < rect[2].min(picture[2]) && rect[1].max(picture[1]) < rect[3].min(picture[3])
}

/// A picture over the second to fourth rows of a paragraph: the first row stays, the others go on
/// below the picture, the next paragraph moves down as far, no text is left under the picture and
/// every line is still there, in the same order. Putting the layout back puts back every line.
#[test]
fn rows_under_a_picture_move_below_it_and_come_back() {
    let content = format!("{}{}", rows(72.0, 700.0, &FIRST), rows(72.0, 620.0, &SECOND));
    let mut doc = page(&content);
    let before = shown(&doc);
    let base = text::page_layout(&doc, 0).unwrap();
    let picture = [60.0, 660.0, 260.0, 690.0];
    text::make_room(&mut doc, 0, &[picture]).unwrap();
    let after = shown(&doc);
    assert_eq!(after.iter().map(|l| &l.0).collect::<Vec<_>>(), before.iter().map(|l| &l.0).collect::<Vec<_>>(), "every line, in order");
    for (text, rect) in &after {
        assert!(!under(*rect, picture), "{text:?} is under the picture: {rect:?}");
    }
    assert_eq!(line(&after, FIRST[0]), line(&before, FIRST[0]), "the row above the picture stays");
    let moved = line(&before, FIRST[1])[1] - line(&after, FIRST[1])[1];
    assert!(moved > 20.0 && line(&after, FIRST[1])[3] < picture[1], "the first covered row goes below the picture: {moved}");
    for text in FIRST[1..].iter().chain(&SECOND) {
        let (a, b) = (line(&before, text), line(&after, text));
        assert!((a[1] - b[1] - moved).abs() < 0.01 && (a[0] - b[0]).abs() < 0.01, "{text:?} moved with the rest: {a:?} -> {b:?}");
    }
    // Back as it was: every line where it was, and the page's content the same.
    text::restore_layout(&mut doc, 0, &base).unwrap();
    assert_eq!(shown(&doc), before);
    assert_eq!(text::page_layout(&doc, 0).unwrap(), base);
}

/// The room is made again for the picture somewhere else: from the layout as it was, so the room
/// left at the old place is given back.
#[test]
fn moving_the_picture_gives_the_old_room_back() {
    let content = format!("{}{}", rows(72.0, 700.0, &FIRST), rows(72.0, 620.0, &SECOND));
    let mut doc = page(&content);
    let before = shown(&doc);
    let base = text::page_layout(&doc, 0).unwrap();
    text::make_room(&mut doc, 0, &[[60.0, 660.0, 260.0, 690.0]]).unwrap();
    text::restore_layout(&mut doc, 0, &base).unwrap();
    let lower = [60.0, 570.0, 260.0, 612.0];
    text::make_room(&mut doc, 0, &[lower]).unwrap();
    let after = shown(&doc);
    for text in FIRST.iter().chain(&SECOND[..1]) {
        assert_eq!(line(&after, text), line(&before, text), "{text:?} is back where it was");
    }
    for text in &SECOND[1..] {
        assert!(line(&after, text)[3] < lower[1], "{text:?} is below the picture now");
    }
}

/// A picture over the left column moves only that column: the right column's rows stay.
#[test]
fn a_picture_in_one_column_leaves_the_other_alone() {
    let right = ["RRRR SSSS TTTT", "UUUU VVVV WWWW", "XXXX YYYY ZZZZ", "RRRS SSST", "TTTU UUUV"];
    let content = format!("{}{}", rows(72.0, 700.0, &FIRST), rows(320.0, 700.0, &right));
    let mut doc = page(&content);
    let before = shown(&doc);
    let picture = [70.0, 670.0, 200.0, 695.0];
    text::make_room(&mut doc, 0, &[picture]).unwrap();
    let after = shown(&doc);
    for text in &right {
        assert_eq!(line(&after, text), line(&before, text), "{text:?} in the other column stays");
    }
    for (text, rect) in &after {
        assert!(!under(*rect, picture), "{text:?} is under the picture");
    }
    assert!(line(&after, FIRST[1])[3] < picture[1]);
}

/// Text that would be pushed off the bottom of the page is refused, and nothing changes. (Below a
/// wide gap the text would not move: the gap gives up its room first.)
#[test]
fn a_page_without_room_is_refused_and_left_as_it_was() {
    let full: Vec<String> = (0..54).map(|i| format!("row{i:02} text")).collect();
    let full: Vec<&str> = full.iter().map(String::as_str).collect();
    let content = format!("{}{}", rows(72.0, 700.0, &FIRST), rows(72.0, 688.0 - 12.0 * 4.0, &full));
    let mut doc = page(&content);
    let before = shown(&doc);
    let error = text::make_room(&mut doc, 0, &[[60.0, 560.0, 260.0, 690.0]]).unwrap_err().to_string();
    assert!(error.contains("no room"), "{error}");
    assert_eq!(shown(&doc), before);
}

/// A picture over no text, or beside it, moves nothing.
#[test]
fn a_picture_beside_the_text_moves_nothing() {
    let mut doc = page(&rows(72.0, 700.0, &FIRST));
    let before = shown(&doc);
    text::make_room(&mut doc, 0, &[[400.0, 600.0, 560.0, 720.0]]).unwrap();
    assert_eq!(shown(&doc), before);
}

/// A box drawn around the paragraph would be left behind by the rows leaving it: refused.
#[test]
fn a_box_around_the_text_is_refused() {
    let content = format!("{}0 G 66 640 200 75 re S\n", rows(72.0, 700.0, &FIRST));
    let mut doc = page(&content);
    let before = shown(&doc);
    let error = text::make_room(&mut doc, 0, &[[60.0, 670.0, 260.0, 690.0]]).unwrap_err().to_string();
    assert!(error.contains("box"), "{error}");
    assert_eq!(shown(&doc), before);
}

/// A paragraph growing over an added picture (its crop clip and its drawing in a stream of its
/// own) leaves that stream as it is: before, the clip moved down alone and cut the picture. The
/// page's own rule under the paragraph still moves.
#[test]
fn a_growing_paragraph_leaves_an_added_items_drawing_alone() {
    let added = "q 72 600 100 44 re W n 0 0 1 rg 72 600 100 44 re f Q";
    let content = format!("{}0 G 72 540 200 1 re f\n", rows(72.0, 700.0, &FIRST));
    let mut doc = page_with(&content, Some(added));
    let block = text::text_blocks(&doc, 0).unwrap()[0].clone();
    let draft = format!("{} {}", block.reflow_text, "tttt uuuu vvvv wwww xxxx yyyy zzzz aaab bbbc cccd dddf");
    let style = text::BlockStyle { push_below: true, ..Default::default() };
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &style).unwrap();
    let p = pdfcraft_model::pages(&doc).into_iter().next().unwrap();
    let streams = text::content_streams(&doc, &p.dict).unwrap();
    let last = streams.last().unwrap();
    assert_eq!(String::from_utf8_lossy(&last.data), added, "the added item's stream is untouched");
    let own = String::from_utf8_lossy(&streams[0].data).into_owned();
    assert!(!own.contains("72 596 200 1 re"), "the page's own rule moved down: {own}");
}

/// Room made already, then a paragraph grew a row under the picture (typed into): that row goes
/// below the picture and the rows already there move down by about a row, not by the gap across
/// the picture. The page has room for that and no more.
#[test]
fn a_row_grown_under_the_picture_pushes_the_rows_below_it_by_a_row() {
    let picture = [60.0, 600.0, 260.0, 670.0];
    let below: Vec<String> = (0..47).map(|i| format!("row{i:02} below")).collect();
    let below: Vec<&str> = below.iter().map(String::as_str).collect();
    let content = format!("{}{}", rows(72.0, 700.0, &["aaaa bbbb", "cccc dddd", "eeee ffff", "grown row"]), rows(72.0, 586.0, &below));
    let mut doc = page(&content);
    let before = shown(&doc);
    text::make_room(&mut doc, 0, &[picture]).unwrap();
    let after = shown(&doc);
    let grown = line(&after, "grown row");
    assert!(grown[3] < picture[1], "the grown row is below the picture: {grown:?}");
    let moved = line(&before, "row00 below")[1] - line(&after, "row00 below")[1];
    assert!(moved > 5.0 && moved < 20.0, "the rows below move by about a row: {moved}");
    assert!(line(&after, "grown row")[1] > line(&after, "row00 below")[3], "and stay in order");
    assert_eq!(line(&after, "eeee ffff"), line(&before, "eeee ffff"));
}

/// A numbered list whose numbers stand apart from their items' text, a blank to fill in between
/// (a lesson book): an item that loses a row gives its room to the items under it, and each of
/// their numbers moves up with its text and its blank. The numbers stayed where they were,
/// a row under their items (Dokuman: Backspace that moved an item's text out to the margin).
#[test]
fn numbers_apart_from_their_items_move_up_with_them() {
    let content = format!(
        "{}{}{}0 G 80 699 25 0.6 re f 80 675 25 0.6 re f\n",
        rows(110.0, 700.0, &["aaaa bbbb cccc", "dddd"]),
        rows(72.0, 676.0, &["2"]),
        rows(110.0, 676.0, &["eeee ffff gggg"]),
    );
    let mut doc = page(&content);
    let before = shown(&doc);
    let blocks = text::text_blocks(&doc, 0).unwrap();
    let item = blocks.iter().position(|b| b.text.starts_with("aaaa")).unwrap();
    let style = text::BlockStyle { push_below: true, ..Default::default() };
    text::rewrite_block(&mut doc, 0, item, Some("aaaa bbbb"), &style).unwrap();
    let after = shown(&doc);
    let rise = |text: &str| line(&after, text)[3] - line(&before, text)[3];
    assert!((rise("eeee ffff gggg") - 12.0).abs() < 0.5, "the next item's text moves up a row: {after:?}");
    assert!((rise("2") - rise("eeee ffff gggg")).abs() < 0.5, "its number moves with it: {after:?}");
}
