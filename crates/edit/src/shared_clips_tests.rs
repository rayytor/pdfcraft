//! Clips that hold more than one text (Dokuman, `text/clips.rs`): a chart's clip with its note and
//! its lines in it follows them when the paragraph above grows or shrinks, and shows after the
//! move what it showed before it, no less and no more.

use super::*;

/// The paragraph that is edited: one row, its bottom a little under 700.
const HEADING: &str = "BT /F1 12 Tf 72 700 Td (A heading over the chart) Tj ET ";
/// Text enough for more rows of it.
const LONGER: &str = "A heading over the chart that was given so many more words that it can no longer stand in the one row it had \
                      and needs a second one under it";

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

/// The box of the text that reads `text`, if any of it shows (what a clip hides is not read).
fn shown(doc: &Document, text: &str) -> Option<[f64; 4]> {
    let read = text::reading_blocks(doc, 0).unwrap();
    let line = text::text_lines(doc, 0).unwrap().into_iter().find(|l| l.text.trim() == text)?;
    read.iter().any(|b| b.text.contains(text)).then_some(line.rect)
}

fn type_over(doc: &mut Document, old: &str, new: &str) {
    let blocks = text::text_blocks(doc, 0).unwrap();
    let at = blocks.iter().position(|b| b.text == old).unwrap_or_else(|| panic!("{old:?} is a paragraph"));
    text::rewrite_block(doc, 0, at, Some(new), &BlockStyle { push_below: true, ..BlockStyle::default() }).unwrap();
}

/// The Federal Reserve's report, page 12: the chart's clip reaches up past the heading over it,
/// and its note stands on the clip's lower edge.
#[test]
fn a_clip_around_a_chart_goes_down_with_its_note_and_its_lines() {
    let chart = "q 60 597 480 120 re W n BT /F1 8 Tf 72 600 Td (The note) Tj ET 72 684 m 500 684 l 72 662 m 500 662 l 72 640 m 500 640 l 72 618 m 500 618 l S Q";
    let mut doc = text_page(&format!("{HEADING}{chart}"));
    let before = shown(&doc, "The note").unwrap();
    type_over(&mut doc, "A heading over the chart", LONGER);
    for doc in [&doc, &reopen(&doc)] {
        let after = shown(doc, "The note").expect("the note still shows");
        let down = before[1] - after[1];
        assert!(down > 10.0, "the note made room: {down}");
        assert_eq!(clips(doc).len(), 1);
        let clip = clips(doc)[0];
        assert!((clip[1] - (597.0 - down)).abs() < 0.01 && (clip[3] - (717.0 - down)).abs() < 0.01, "the clip went as far: {clip:?}, {down}");
    }
    // And back up, when the words are taken out again.
    type_over(&mut doc, LONGER, "A heading over the chart");
    let back = shown(&doc, "The note").expect("the note still shows");
    assert!((back[1] - before[1]).abs() < 0.5, "{back:?} {before:?}");
    assert!(clips(&doc)[0][1] <= back[1], "the whole of its row: {:?} {back:?}", clips(&doc));
}

#[test]
fn a_clip_that_also_holds_what_stays_grows_over_both() {
    // The heading stands in the chart's clip itself.
    let mut doc = text_page(&format!(
        "q 60 597 480 120 re W n {HEADING}BT /F1 8 Tf 72 600 Td (The note) Tj ET 72 684 m 500 684 l 72 662 m 500 662 l 72 640 m 500 640 l 72 618 m 500 618 l S Q"
    ));
    let before = shown(&doc, "The note").unwrap();
    type_over(&mut doc, "A heading over the chart", LONGER);
    for doc in [&doc, &reopen(&doc)] {
        let after = shown(doc, "The note").expect("the note still shows");
        let clip = clips(doc)[0];
        assert!((clip[3] - 717.0).abs() < 0.01, "its top stays over the heading: {clip:?}");
        assert!((clip[1] - (597.0 - (before[1] - after[1]))).abs() < 0.01, "its bottom went with the note: {clip:?}");
        assert!(clip[1] <= after[1], "the whole of the note's row shows: {clip:?} {after:?}");
    }
}

/// The same under a transformation that turns the page upside down, as many programs write it.
#[test]
fn a_clip_grows_in_the_space_it_was_drawn_in() {
    let lines = "144 232 m 1000 232 l 144 276 m 1000 276 l 144 320 m 1000 320 l 144 364 m 1000 364 l S";
    let note = format!("BT /F1 16 Tf 1 0 0 -1 144 400 Tm (The note) Tj ET {lines}");
    let heading = "BT /F1 24 Tf 1 0 0 -1 144 200 Tm (A heading over the chart) Tj ET";
    let mut doc = text_page(&format!("0.5 0 0 -0.5 0 800 cm q 120 166 960 240 re W n {heading} {note} Q"));
    let before = shown(&doc, "The note").unwrap();
    type_over(&mut doc, "A heading over the chart", LONGER);
    let down = before[1] - shown(&doc, "The note").expect("the note still shows")[1];
    assert!(down > 10.0, "the note made room: {down}");
    let clip = clips(&doc)[0];
    assert!((clip[1] - 166.0).abs() < 0.01 && (clip[3] - (406.0 + 2.0 * down)).abs() < 0.01, "{clip:?} {down}");
}

/// A row hidden under the clip's edge goes down with the rest, and is hidden under the edge the
/// clip has then.
#[test]
fn a_clip_that_grows_keeps_hiding_what_it_hid() {
    let chart = "BT /F1 8 Tf 72 600 Td (The note) Tj ET 72 684 m 500 684 l 72 662 m 500 662 l 72 640 m 500 640 l 72 618 m 500 618 l S";
    let hidden = "BT /F1 8 Tf 72 584 Td (A hidden row) Tj ET";
    let mut doc = text_page(&format!("q 60 597 480 120 re W n {HEADING}{chart} {hidden} Q"));
    assert_eq!(shown(&doc, "A hidden row"), None);
    type_over(&mut doc, "A heading over the chart", LONGER);
    assert!(clips(&doc)[0][1] < 590.0, "{:?}", clips(&doc));
    assert!(shown(&doc, "The note").is_some());
    assert_eq!(shown(&doc, "A hidden row"), None, "what was hidden still is");
}

/// A panel beside the heading that stays, and that the clip cuts off at its lower edge: the clip
/// can't grow without showing more of the panel, so it is left as it was.
#[test]
fn a_clip_does_not_grow_over_what_it_hides() {
    let chart = "BT /F1 8 Tf 72 600 Td (The note) Tj ET 72 684 m 500 684 l 72 662 m 500 662 l 72 640 m 500 640 l 72 618 m 500 618 l S";
    let panel = "0.8 g 510 500 20 210 re f 0 g";
    let mut doc = text_page(&format!("q 60 597 480 120 re W n {panel} {HEADING}{chart} Q"));
    type_over(&mut doc, "A heading over the chart", LONGER);
    assert_eq!(clips(&doc), [[60.0, 597.0, 540.0, 717.0]], "the clip is as it was");
    assert!(streams(&doc, 0).join("\n").contains("510 500 20 210 re"), "the panel stayed");
}

/// A shape that stays hidden when what is over it moves up: the clip goes up with all it holds.
#[test]
fn a_clip_goes_up_with_a_line_it_hides() {
    let chart = "q 60 597 480 120 re W n BT /F1 8 Tf 72 600 Td (The note) Tj ET 72 684 m 500 684 l 72 662 m 500 662 l 72 640 m 500 640 l 72 618 m 500 618 l S 1 0 0 rg 72 585 300 6 re f Q";
    let mut doc = text_page(&format!(
        "BT /F1 12 Tf 72 714 Td (A heading over the chart that fills the whole of its first row and then) Tj 0 -14 Td (a second row.) Tj ET {chart}"
    ));
    let old = text::text_blocks(&doc, 0).unwrap()[0].text.clone();
    let before = shown(&doc, "The note").unwrap();
    type_over(&mut doc, &old, "A heading");
    let up = shown(&doc, "The note").expect("the note still shows")[1] - before[1];
    assert!(up > 10.0, "{up}");
    let clip = clips(&doc)[0];
    assert!((clip[1] - (597.0 + up)).abs() < 0.01, "the bar under the clip's edge is still under it: {clip:?} {up}");
}

/// A picture in a clip of its own takes that clip along: moved as a drawing too, the clip went
/// twice as far and cut the picture.
#[test]
fn a_picture_and_its_own_clip_move_once() {
    let picture = "q 100 580 200 100 re W n 200 0 0 100 100 580 cm /Im0 Do Q";
    let mut doc = image_page_with(&format!("{HEADING}{picture}"));
    let before = images::page_images(&doc, 0).unwrap()[0].clone();
    let old = text::text_blocks(&doc, 0).unwrap()[0].text.clone();
    type_over(&mut doc, &old, LONGER);
    let after = images::page_images(&doc, 0).unwrap()[0].clone();
    let down = before.rect[1] - after.rect[1];
    assert!(down > 10.0, "{down}");
    let (rect, visible) = (after.rect, after.visible_rect.unwrap());
    assert!(rect.iter().zip(visible).all(|(a, b)| (a - b).abs() < 0.01), "all of the picture shows: {rect:?} {visible:?}");
}

/// A shade as large as the page drawn in the clip of a table's cell (the PDF of RFC 9110): the
/// shade itself stays, and the cell's clip goes down with the cell's text, which takes the shade
/// with it.
#[test]
fn a_cells_shade_goes_down_with_its_cell() {
    let cell = "q 60 660 480 20 re W n 0.9 g 10 10 580 780 re f Q 0 g BT /F1 12 Tf 72 665 Td (The cell) Tj ET";
    let mut doc = text_page(&format!("{HEADING}{cell}"));
    let before = shown(&doc, "The cell").unwrap();
    type_over(&mut doc, "A heading over the chart", LONGER);
    let down = before[1] - shown(&doc, "The cell").unwrap()[1];
    assert!(down > 10.0, "{down}");
    let clip = clips(&doc)[0];
    assert!((clip[1] - (660.0 - down)).abs() < 0.01 && (clip[3] - (680.0 - down)).abs() < 0.01, "{clip:?} {down}");
}

/// A comma drawn in a clip of its own, in the middle of a row that is in none (the Federal
/// Reserve's report, page 44): moved with the row, it is still a part of it.
#[test]
fn a_part_of_a_row_in_a_clip_of_its_own_stays_in_the_row() {
    let row = "BT /F1 12 Tf 1 0 0 1 72 670 Tm (for Japan) Tj ET q 60 597 480 120 re W n BT /F1 12 Tf 1 0 0 1 124.03 670 Tm (,) Tj ET Q \
               BT /F1 12 Tf 1 0 0 1 130.7 670 Tm (Tokyo Stock Price Index) Tj ET";
    let mut doc = text_page(&format!("{HEADING}{row}"));
    let texts = |doc: &Document| text::text_blocks(doc, 0).unwrap().into_iter().map(|b| b.text).collect::<Vec<_>>();
    let before = texts(&doc);
    assert_eq!(before.len(), 2, "{before:?}");
    type_over(&mut doc, "A heading over the chart", LONGER);
    assert_eq!(texts(&doc)[1..], before[1..]);
}
