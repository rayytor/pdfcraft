//! The box around a paragraph grows with it, and keeps its size when the paragraph loses rows (Dokuman, `text/boxes.rs`).

use super::*;

const SHORT: &str = "A sentence in the box";
/// Text enough for one more row of it, in a box as wide as the page's text.
const LONGER: &str = "A sentence in the box that was given so many more words that it can no longer stand in the one row it had \
                      and needs a second one under it";

fn type_over(doc: &mut Document, old: &str, new: &str) {
    let blocks = text::text_blocks(doc, 0).unwrap();
    let at = blocks.iter().position(|b| b.text == old).unwrap_or_else(|| panic!("{old:?} is a paragraph: {blocks:?}"));
    text::rewrite_block(doc, 0, at, Some(new), &BlockStyle { push_below: true, ..BlockStyle::default() }).unwrap();
}

/// The box of the paragraph that starts with `start`.
fn rect(doc: &Document, start: &str) -> [f64; 4] {
    text::text_blocks(doc, 0).unwrap().into_iter().find(|b| b.text.starts_with(start)).unwrap_or_else(|| panic!("{start:?}")).rect
}

fn painted(doc: &Document) -> Vec<[f64; 4]> {
    text::painted_paths(doc, 0)
}

/// The box `[x0, y0, x1, y1]` of each rectangle the page clips with, in order.
fn clips(doc: &Document) -> Vec<[f64; 4]> {
    let content = streams(doc, 0).join("\n");
    let words: Vec<&str> = content.split_whitespace().collect();
    let at = (4..words.len().saturating_sub(1)).filter(|i| words[*i] == "re" && words[i + 1].starts_with('W'));
    at.map(|i| {
        let n: Vec<f64> = words[i - 4..i].iter().map(|w| w.parse().unwrap()).collect();
        [n[0], n[1], n[0] + n[2], n[1] + n[3]]
    })
    .collect()
}

fn same(a: &[[f64; 4]], b: &[[f64; 4]]) -> bool {
    a.len() == b.len() && a.iter().flatten().zip(b.iter().flatten()).all(|(a, b)| (a - b).abs() < 0.01)
}

/// Types the longer text into `page` and then the short one again, which leaves the boxes and what
/// lies under them where they were. `boxes` are the page's shapes
/// after the first, for how far down the paragraph's new row reaches.
fn grows_and_stays(page: &str, boxes: impl Fn(f64) -> Vec<[f64; 4]>) {
    let mut doc = text_page(page);
    let (text, under) = (rect(&doc, SHORT), rect(&doc, "Under the box"));
    type_over(&mut doc, SHORT, LONGER);
    for doc in [&doc, &reopen(&doc)] {
        let now = rect(doc, SHORT);
        let down = under[1] - rect(doc, "Under the box")[1];
        assert!(down > 10.0, "what lies under the box made room: {down}");
        assert!((text[1] - now[1] - down).abs() < 1.5 && (text[3] - now[3]).abs() < 1.5, "by the paragraph's new row: {text:?} {now:?} {down}");
        assert!(same(&painted(doc), &boxes(down)), "{:?}, {down} down", painted(doc));
    }
    let (grown, lower) = (painted(&doc), rect(&doc, "Under the box"));
    type_over(&mut doc, LONGER, SHORT);
    for doc in [&doc, &reopen(&doc)] {
        assert!(same(&painted(doc), &grown), "{:?} {grown:?}", painted(doc));
        assert_eq!(rect(doc, "Under the box"), lower);
    }
}

const TEXT: &str = "BT /F1 12 Tf 72 700 Td (A sentence in the box) Tj ET BT /F1 12 Tf 72 670 Td (Under the box) Tj ET";

#[test]
fn a_filled_panel_grows_with_its_text() {
    grows_and_stays(&format!("0.9 g 60 690 480 30 re f 0 g {TEXT}"), |d| vec![[60.0, 690.0 - d, 540.0, 720.0]]);
}

#[test]
fn a_stroked_frame_grows_with_its_text() {
    grows_and_stays(&format!("60 690 480 30 re S {TEXT}"), |d| vec![[60.0, 690.0 - d, 540.0, 720.0]]);
    // Drawn as a closed path.
    grows_and_stays(&format!("60 690 m 540 690 l 540 720 l 60 720 l h S {TEXT}"), |d| vec![[60.0, 690.0 - d, 540.0, 720.0]]);
}

/// Four lines are four shapes: all meet again when the paragraph has grown. When it loses rows the
/// rule under it goes up as every rule under a paragraph does, and the sides end at it again.
#[test]
fn a_frame_of_four_lines_grows_with_its_text() {
    let mut doc = text_page(&format!("60 690 m 540 690 l S 540 690 m 540 720 l S 540 720 m 60 720 l S 60 720 m 60 690 l S {TEXT}"));
    let under = rect(&doc, "Under the box");
    type_over(&mut doc, SHORT, LONGER);
    let low = 690.0 - (under[1] - rect(&doc, "Under the box")[1]);
    assert!(low < 680.0, "{low}");
    let frame = |low: f64| [[60.0, low, 540.0, low], [540.0, low, 540.0, 720.0], [60.0, 720.0, 540.0, 720.0], [60.0, low, 60.0, 720.0]];
    assert!(same(&painted(&doc), &frame(low)), "{:?}", painted(&doc));
    type_over(&mut doc, LONGER, SHORT);
    assert!(same(&painted(&doc), &frame(690.0)), "{:?}", painted(&doc));
}

/// The bar beside a quotation, as browsers draw it: a wide fill that a clip leaves a line of. It is as high
/// as the quotation, and what lies under that comes back up.
#[test]
fn a_bar_beside_a_quotation_ends_with_it() {
    let mut doc = text_page(&format!("q 60 696 1 20 re W n 0.8 g 60 696 480 20 re f Q 0 g {TEXT}"));
    let under = rect(&doc, "Under the box");
    type_over(&mut doc, SHORT, LONGER);
    let down = under[1] - rect(&doc, "Under the box")[1];
    assert!(down > 10.0 && same(&clips(&doc), &[[60.0, 696.0 - down, 61.0, 716.0]]), "{:?}", clips(&doc));
    type_over(&mut doc, LONGER, SHORT);
    assert!(same(&clips(&doc), &[[60.0, 696.0, 61.0, 716.0]]), "{:?}", clips(&doc));
    assert!((rect(&doc, "Under the box")[1] - under[1]).abs() < 0.5);
}

/// The same under a transformation that turns the page upside down, as many programs write it.
#[test]
fn a_panel_grows_in_the_space_it_was_drawn_in() {
    grows_and_stays(&format!("q 0.5 0 0 -0.5 0 800 cm 0.9 g 120 160 960 60 re f Q 0 g {TEXT}"), |d| vec![[60.0, 690.0 - d, 540.0, 720.0]]);
}

/// A page-wide fill that a clip gives the shape of the panel (the PDF of RFC 9110).
#[test]
fn a_clip_that_shapes_a_panel_grows_with_its_text() {
    let mut doc = text_page(&format!("q 60 690 480 30 re W n 0.9 g 0 0 600 800 re f Q 0 g {TEXT}"));
    let under = rect(&doc, "Under the box");
    type_over(&mut doc, SHORT, LONGER);
    let down = under[1] - rect(&doc, "Under the box")[1];
    assert!(down > 10.0, "{down}");
    assert!(same(&clips(&doc), &[[60.0, 690.0 - down, 540.0, 720.0]]), "{:?} {down}", clips(&doc));
}

/// A paragraph alone in a clip: the new row was hidden by it.
#[test]
fn a_clip_around_one_paragraph_grows_with_it() {
    let mut doc = text_page("q 60 694 480 24 re W n BT /F1 12 Tf 72 700 Td (A sentence in the box) Tj ET Q");
    type_over(&mut doc, SHORT, LONGER);
    for doc in [&doc, &reopen(&doc)] {
        let (clip, text) = (clips(doc)[0], rect(doc, SHORT));
        assert!(clip[1] < text[1] && clip[3] == 718.0, "all of the new row shows: {clip:?} {text:?}");
        assert!(text::reading_blocks(doc, 0).unwrap().iter().any(|b| b.text.contains("a second one under it")));
    }
    let grown = clips(&doc);
    type_over(&mut doc, LONGER, SHORT);
    assert!(same(&clips(&doc), &grown), "{:?}", clips(&doc));
}

/// A one-row cell whose text is clipped to its row (Google Docs clips every cell's text so),
/// beside a cell of two rows: Enter in it makes a second row that the table's row has room for.
/// The rules stay where they are, and the clip grows over the new row, which it had cut away: the
/// row was in the file and shown by nothing.
#[test]
fn a_cells_clip_grows_with_a_new_row_that_its_tables_row_has_room_for() {
    let rules = "0.5 w 60 720 m 540 720 l S 60 680 m 540 680 l S 60 680 m 60 720 l S 300 680 m 300 720 l S 540 680 m 540 720 l S";
    let left = "q 62 702 236 15 re W n BT /F1 12 Tf 66 705 Td (Left cell) Tj ET Q";
    let right = "BT /F1 12 Tf 306 705 Td (Right cell has) Tj 0 -15 Td (two rows) Tj ET";
    let mut doc = text_page(&format!("{rules} {left} {right}"));
    let (lines, beside) = (painted(&doc), rect(&doc, "Right cell"));
    let blocks = text::text_blocks(&doc, 0).unwrap();
    let at = blocks.iter().position(|b| b.text == "Left cell").unwrap_or_else(|| panic!("{blocks:?}"));
    let style = BlockStyle { push_below: true, ids: true, paragraphs: true, ..BlockStyle::default() };
    text::rewrite_block(&mut doc, 0, at, Some("Left\ncell"), &style).unwrap();
    for doc in [&doc, &reopen(&doc)] {
        assert!(same(&painted(doc), &lines), "the table's rules stay: {:?}", painted(doc));
        assert_eq!(rect(doc, "Right cell"), beside);
        let (clip, new) = (clips(doc)[0], rect(doc, "cell"));
        assert!(new[3] < 702.0, "the new row stands under the first: {new:?}");
        assert!(clip[1] <= new[1] + 0.01 && clip[3] >= 716.9, "all of the new row shows: {clip:?} {new:?}");
    }
}

/// Two rows of two cells between drawn rules, the upright ones in a piece for each row.
#[test]
fn a_tables_row_grows_with_a_cell() {
    let rules = "60 720 m 540 720 l S 60 690 m 540 690 l S 60 660 m 540 660 l S \
                 60 690 m 60 720 l S 440 690 m 440 720 l S 540 690 m 540 720 l S \
                 60 660 m 60 690 l S 440 660 m 440 690 l S 540 660 m 540 690 l S";
    let cells = "BT /F1 12 Tf 72 700 Td (A sentence in the box) Tj ET BT /F1 12 Tf 452 700 Td (Beside) Tj ET \
                 BT /F1 12 Tf 72 670 Td (Under the box) Tj ET BT /F1 12 Tf 452 670 Td (Last) Tj ET";
    let mut doc = text_page(&format!("{rules} {cells}"));
    let (beside, last) = (rect(&doc, "Beside"), rect(&doc, "Last"));
    // Set to the cell's width, as a longer text in a cell is.
    let at = text::text_blocks(&doc, 0).unwrap().iter().position(|b| b.text == SHORT).unwrap();
    let longer = "A sentence in the box\nand a second row";
    text::rewrite_block(&mut doc, 0, at, Some(longer), &BlockStyle { push_below: true, ..BlockStyle::default() }).unwrap();
    let d = last[1] - rect(&doc, "Last")[1];
    assert!(d > 10.0, "{d}");
    let rule = |y: f64| [60.0, y, 540.0, y];
    let upright = |x: f64, low: f64, high: f64| [x, low, x, high];
    let expected = [
        rule(720.0),
        rule(690.0 - d),
        rule(660.0 - d),
        upright(60.0, 690.0 - d, 720.0),
        upright(440.0, 690.0 - d, 720.0),
        upright(540.0, 690.0 - d, 720.0),
        upright(60.0, 660.0 - d, 690.0 - d),
        upright(440.0, 660.0 - d, 690.0 - d),
        upright(540.0, 660.0 - d, 690.0 - d),
    ];
    assert!(same(&painted(&doc), &expected), "{:?} {d}", painted(&doc));
    assert_eq!(rect(&doc, "Beside"), beside, "the cell beside it stays at the top of the row");
}

/// A number in the middle of a high row, far from its rules, goes down with the row (the data sheet
/// of the MSP430, page 2).
#[test]
fn what_stands_in_a_row_under_the_cell_goes_with_the_row() {
    let rules = "60 720 m 540 720 l S 60 690 m 540 690 l S 60 625 m 540 625 l S 60 625 m 60 720 l S 440 625 m 440 720 l S 540 625 m 540 720 l S";
    let cells = "BT /F1 12 Tf 72 700 Td (A cell) Tj ET BT /F1 12 Tf 72 670 Td (Under it) Tj ET BT /F1 12 Tf 480 637 Td (7) Tj ET";
    let mut doc = text_page(&format!("{rules} {cells}"));
    let (under, number) = (rect(&doc, "Under it"), rect(&doc, "7"));
    type_over(&mut doc, "A cell", "A cell\nof two rows");
    let down = under[1] - rect(&doc, "Under it")[1];
    assert!(down > 10.0 && (number[1] - rect(&doc, "7")[1] - down).abs() < 0.01, "{down} {number:?} {:?}", rect(&doc, "7"));
    assert!(painted(&doc).contains(&[60.0, 625.0 - down, 60.0, 720.0]), "{:?}", painted(&doc));
}

/// A box with a curve in it, one around a picture, and one around a drawing that stays.
#[test]
fn a_box_with_a_curve_or_a_figure_in_it_stays() {
    let round = "70 690 m 530 690 l 540 690 540 700 540 700 c 540 710 l 540 720 530 720 530 720 c 70 720 l 60 720 60 710 60 710 c 60 700 l 60 690 70 690 70 690 c h S";
    let curve = "60 600 480 120 re S 400 610 m 430 760 460 560 500 710 c S";
    for content in [round, curve] {
        let mut doc = text_page(&format!("{content} {TEXT}"));
        let before = painted(&doc);
        type_over(&mut doc, SHORT, LONGER);
        assert!(same(&painted(&doc), &before), "{:?} {before:?}", painted(&doc));
    }
    let mut doc = image_page_with("60 600 480 120 re S q 100 0 0 90 420 610 cm /Im0 Do Q BT /F1 12 Tf 72 700 Td (A sentence in the box) Tj ET");
    let before = painted(&doc);
    let picture = images::page_images(&doc, 0).unwrap()[0].rect;
    type_over(&mut doc, SHORT, LONGER);
    assert!(same(&painted(&doc), &before), "{:?}", painted(&doc));
    assert_eq!(images::page_images(&doc, 0).unwrap()[0].rect, picture);
}

/// A box whose lower edge would leave the page, or a page's background, stays as it is.
#[test]
fn a_box_does_not_leave_the_page() {
    for shape in ["60 5 480 30 re S", "0 0 600 800 re S"] {
        let mut doc = text_page(&format!("{shape} BT /F1 12 Tf 72 15 Td (A sentence in the box) Tj ET"));
        let before = painted(&doc);
        type_over(&mut doc, SHORT, LONGER);
        assert!(same(&painted(&doc), &before), "{:?}", painted(&doc));
    }
}
