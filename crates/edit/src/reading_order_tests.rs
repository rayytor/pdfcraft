//! Reading order (Dokuman, `text_regions/reading.rs`): the paragraphs of a page come out in the
//! order they are read and in one piece, whatever order the page draws its text in.

use super::*;

const SIZE: f64 = 10.0;
const STEP: f64 = 12.0;

/// One row of text, drawn as a text object of its own.
fn row(x: f64, y: f64, text: &str) -> String {
    format!("BT /F1 {SIZE} Tf {x} {y} Td ({text}) Tj ET\n")
}

/// The rows of a paragraph from `top` down.
fn rows(x: f64, top: f64, texts: &[&str]) -> Vec<String> {
    texts.iter().enumerate().map(|(i, t)| row(x, top - STEP * i as f64, t)).collect()
}

fn texts(content: &str) -> Vec<String> {
    let doc = text_page(content);
    text::text_blocks(&doc, 0).unwrap().iter().map(|b| b.text.clone()).collect()
}

/// Two paragraphs, each broken where the next word does not fit in 200 points.
const LEFT: [&str; 6] = [
    "The left column tells about a river that runs",
    "from the hills down to the sea, past villages",
    "and fields and under a good number of",
    "bridges, some of which were built before",
    "anyone wrote down who had paid for them",
    "or what they had cost.",
];

const RIGHT: [&str; 6] = [
    "The right column is about the mountain",
    "above the valley, where the snow stays until",
    "late in the spring and where the shepherds",
    "have their huts, made of stone and turf, that",
    "stand there through the winter with nobody in",
    "them at all.",
];

#[test]
fn two_columns_drawn_row_by_row_across_both_are_two_paragraphs() {
    let (left, right) = (rows(60.0, 700.0, &LEFT), rows(320.0, 700.0, &RIGHT));
    let across: String = left.iter().zip(&right).flat_map(|(l, r)| [l.as_str(), r.as_str()]).collect();
    let heading = row(60.0, 740.0, "A heading over both of the columns");
    let expected = ["A heading over both of the columns".to_string(), LEFT.join(" "), RIGHT.join(" ")];
    // The heading is read first, wherever it is drawn.
    assert_eq!(texts(&format!("{heading}{across}")), expected);
    assert_eq!(texts(&format!("{across}{heading}")), expected);
}

#[test]
fn a_sidebar_drawn_in_the_middle_of_a_paragraph_leaves_it_whole() {
    let body = rows(60.0, 700.0, &LEFT);
    let side = rows(400.0, 690.0, &["A note beside", "the text"]).concat();
    let content = format!("{}{side}{}", body[..3].concat(), body[3..].concat());
    assert_eq!(texts(&content), [LEFT.join(" "), "A note beside the text".to_string()]);
}

#[test]
fn a_paragraph_drawn_from_the_bottom_up_reads_from_the_top() {
    let mut up = rows(60.0, 700.0, &LEFT);
    up.reverse();
    assert_eq!(texts(&up.concat()), [LEFT.join(" ")]);
}

#[test]
fn a_page_of_one_column_drawn_in_order_comes_out_as_its_runs_come() {
    let content =
        [row(60.0, 740.0, "A heading over the text"), rows(60.0, 700.0, &LEFT).concat(), rows(60.0, 600.0, &RIGHT).concat(), row(280.0, 40.0, "12")]
            .concat();
    let doc = text_page(&content);
    let blocks = text::text_blocks(&doc, 0).unwrap();
    let texts: Vec<&str> = blocks.iter().map(|b| b.text.as_str()).collect();
    assert_eq!(texts, ["A heading over the text", &LEFT.join(" "), &RIGHT.join(" "), "12"]);
    let of_rows: Vec<Vec<Vec<usize>>> = blocks.iter().map(|b| b.rows.clone()).collect();
    let single = |range: std::ops::Range<usize>| range.map(|i| vec![i]).collect::<Vec<_>>();
    assert_eq!(of_rows, [single(0..1), single(1..7), single(7..13), single(13..14)]);
}

#[test]
fn cells_drawn_row_by_row_stay_in_the_order_of_their_table() {
    let cells = [["Supply", "3.3 V", "typical"], ["Current", "12 mA", "at most"], ["Clock", "16 MHz", "typical"], ["Flash", "8 KB", "at least"]];
    let content: String = cells
        .iter()
        .enumerate()
        .flat_map(|(r, c)| c.iter().enumerate().map(move |(x, t)| row(60.0 + 150.0 * x as f64, 700.0 - 24.0 * r as f64, t)))
        .collect();
    assert_eq!(texts(&content), cells.concat());
}

#[test]
fn a_link_drawn_after_the_page_reads_in_the_gap_its_line_leaves() {
    // One TJ with a jump over the place of the link, which is drawn after the next paragraph.
    let content = "BT /F1 10 Tf 60 700 Td [(This sentence leaves a place for) -3000 (and then goes on to its end.)] TJ ET\n\
                   BT /F1 10 Tf 60 660 Td (Another paragraph of the page.) Tj ET\n";
    let doc = text_page(content);
    let first = &text::text_lines(&doc, 0).unwrap()[0];
    let gap = first.ink.windows(2).map(|w| (w[0][2], w[1][0])).max_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0))).unwrap();
    let link = format!("BT /F1 10 Tf {} 700 Td (a link) Tj ET\n", gap.0 + 2.8);
    assert_eq!(
        texts(&format!("{content}{link}")),
        ["This sentence leaves a place for a link and then goes on to its end.", "Another paragraph of the page."]
    );
}

#[test]
fn an_edit_of_a_page_drawn_out_of_order_keeps_the_order_and_every_other_paragraph() {
    let (left, right) = (rows(60.0, 700.0, &LEFT), rows(320.0, 700.0, &RIGHT));
    let across: String = left.iter().zip(&right).flat_map(|(l, r)| [l.as_str(), r.as_str()]).collect();
    let mut doc = text_page(&across);
    let style = BlockStyle { push_below: true, ids: true, ..BlockStyle::default() };
    text::rewrite_block(&mut doc, 0, 0, Some("The left column is one short row now."), &style).unwrap();
    let after = |doc: &Document| text::text_blocks(doc, 0).unwrap().iter().map(|b| b.text.clone()).collect::<Vec<_>>();
    assert_eq!(after(&doc), ["The left column is one short row now.".to_string(), RIGHT.join(" ")]);
    text::rewrite_block(&mut doc, 0, 1, Some("And so is the right one."), &style).unwrap();
    assert_eq!(after(&reopen(&doc)), ["The left column is one short row now.", "And so is the right one."]);
}

#[test]
fn a_new_paragraph_is_written_where_it_is_read_and_changes_no_other() {
    let page = [rows(60.0, 700.0, &LEFT).concat(), rows(60.0, 500.0, &RIGHT).concat()].concat();
    let end = text::text_lines(&text_page(&page), 0).unwrap()[5].rect[2];
    // Between the two, right under the first, and right after its last row.
    for rect in [[60.0, 540.0, 300.0, 580.0], [60.0, 600.0, 300.0, 637.0], [end + 3.0, 600.0, end + 200.0, 649.0]] {
        let mut doc = text_page(&page);
        text::create_text_block(&mut doc, 0, rect, "Entirely new words", &BlockStyle { size: Some(SIZE), ..BlockStyle::default() }).unwrap();
        let all = text::text_blocks(&doc, 0).unwrap().iter().map(|b| b.text.clone()).collect::<Vec<_>>().join("|");
        for whole in [LEFT.join(" "), RIGHT.join(" "), "Entirely new words".to_string()] {
            assert!(all.contains(&whole), "{rect:?}: {all}");
        }
    }
}

#[test]
fn the_last_rows_of_two_columns_are_no_foot_and_a_heading_under_them_is_read_after_both() {
    let (left, right) = (rows(60.0, 700.0, &LEFT), rows(320.0, 700.0, &RIGHT));
    let under = row(60.0, 600.0, "What comes next");
    let wide = row(60.0, 586.0, "One row of text that runs across the whole page, under the two columns and under the heading.");
    let foot = [row(60.0, 40.0, "A title"), row(500.0, 40.0, "7")].concat();
    let content = [foot, under, right.concat(), wide, left.concat()].concat();
    let found = texts(&content);
    assert_eq!(found[..3], [LEFT.join(" "), RIGHT.join(" "), found[2].clone()], "{found:?}");
    assert!(found[2].starts_with("What comes next"), "{found:?}");
    assert_eq!(found[found.len() - 2..], ["A title", "7"]);
}

#[test]
fn a_figure_under_two_columns_is_read_after_both() {
    // Its caption and the labels on its sides leave the strip between the columns free.
    let (left, right) = (rows(60.0, 700.0, &LEFT), rows(320.0, 700.0, &RIGHT));
    let figure = [row(60.0, 617.0, "4. A figure"), row(75.0, 594.0, "Daily"), row(500.0, 594.0, "Percent")].concat();
    let expected = [LEFT.join(" "), RIGHT.join(" "), "4. A figure".into(), "Daily".into(), "Percent".into()];
    assert_eq!(texts(&format!("{}{}{figure}", left.concat(), right.concat())), expected);
    assert_eq!(texts(&format!("{figure}{}{}", right.concat(), left.concat())), expected);
}

#[test]
fn a_numbered_paragraph_with_a_link_and_a_bullet_drawn_later_stays_whole_when_it_is_pushed_down() {
    let item = "BT /F1 10 Tf 60 700 Td (A first paragraph that the edit makes some rows longer.) Tj ET\n\
                BT /F1 10 Tf 75 660 Td [(This sentence leaves a place for) -3000 (and then goes on to its end.)] TJ ET\n\
                BT /F1 10 Tf 60 620 Td (The last paragraph of the page.) Tj ET\n";
    let doc = text_page(item);
    let line = text::text_lines(&doc, 0).unwrap().into_iter().find(|l| l.text.starts_with("This")).unwrap();
    let gap = line.ink.windows(2).map(|w| (w[0][2], w[1][0])).max_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0))).unwrap();
    let later = format!("BT /F1 10 Tf {} 660 Td (a link) Tj ET\n{}", gap.0 + 2.8, row(68.0, 660.0, "- "));
    let mut doc = text_page(&format!("{item}{later}"));
    let style = BlockStyle { push_below: true, ids: true, ..BlockStyle::default() };
    let others = ["- This sentence leaves a place for a link and then goes on to its end.", "The last paragraph of the page."];
    let read = |doc: &Document| text::text_blocks(doc, 0).unwrap().iter().skip(1).map(|b| b.text.clone()).collect::<Vec<_>>();
    assert_eq!(read(&doc), others);
    for more in 2..5 {
        let text = "These words make the first paragraph of the page longer. ".repeat(more * 2);
        text::rewrite_block(&mut doc, 0, 0, Some(text.trim_end()), &style).unwrap();
        doc = reopen(&doc);
        assert_eq!(read(&doc), others);
    }
}

#[test]
fn three_columns_drawn_row_by_row_are_read_one_after_the_other() {
    let narrow = |x: f64, texts: &[&str; 6]| rows(x, 700.0, &texts.map(|t| t));
    let (a, b, c) = (narrow(40.0, &LEFT), narrow(290.0, &RIGHT), narrow(540.0, &LEFT));
    let across: String = a.iter().zip(&b).zip(&c).flat_map(|((a, b), c)| [a.as_str(), b.as_str(), c.as_str()]).collect();
    assert_eq!(texts(&across), [LEFT.join(" "), RIGHT.join(" "), LEFT.join(" ")]);
    assert_eq!(texts(&[c.concat(), b.concat(), a.concat()].concat()), [LEFT.join(" "), RIGHT.join(" "), LEFT.join(" ")]);
}

#[test]
fn a_line_of_labels_over_two_columns_is_read_before_both() {
    // `Date` stands over the right column, close enough to be its first row.
    let labels = [row(60.0, 720.0, "Sign here"), row(400.0, 720.0, "Date")].concat();
    let content = [labels, rows(60.0, 700.0, &LEFT).concat(), rows(320.0, 700.0, &RIGHT).concat()].concat();
    assert_eq!(texts(&content), ["Sign here".to_string(), "Date".into(), LEFT.join(" "), RIGHT.join(" ")]);
}

#[test]
fn a_larger_heading_beside_the_first_row_of_the_left_column_is_read_with_the_right_one() {
    let heading = "BT /F1 16 Tf 320 698 Td (A large heading) Tj ET\n";
    let content = [heading.to_string(), rows(320.0, 674.0, &RIGHT).concat(), rows(60.0, 700.0, &LEFT).concat()].concat();
    assert_eq!(texts(&content), [LEFT.join(" "), "A large heading".to_string(), RIGHT.join(" ")]);
}

#[test]
fn notes_set_so_close_that_their_boxes_touch_stay_in_order() {
    // Ten points apart in a font of ten; the first is drawn last.
    let note = |at: usize, text: &str| row(60.0, 700.0 - 10.0 * at as f64, text);
    let notes = ["1. All dimensions are in millimetres.", "2. This drawing is subject to change.", "3. Reference number one."];
    let content = [note(1, notes[1]), note(2, notes[2]), row(300.0, 400.0, "A label"), note(0, notes[0])].concat();
    assert_eq!(texts(&content)[..3], notes);
}

/// A list in narrow columns with its entries apart from each other: nothing says that it is no table
/// but the order in which it is drawn, the last column first.
#[test]
fn a_list_drawn_down_its_narrow_columns_is_not_read_across_them() {
    let stops: Vec<(usize, usize)> = [4, 0, 1, 2, 3].into_iter().flat_map(|column| (0..8).map(move |row| (column, row))).collect();
    let names: Vec<String> = stops.iter().map(|(column, row)| format!("Stop {column}{row}")).collect();
    let entry = |((column, line), name): (&(usize, usize), &String)| row(40.0 + 110.0 * *column as f64, 700.0 - 40.0 * *line as f64, name);
    let down: String = stops.iter().zip(&names).map(entry).collect();
    assert_eq!(texts(&down), names);
}

/// Without its long neighbour only the numbers tell that a short item and its bullet belong together.
#[test]
fn a_short_item_with_its_bullet_drawn_later_stays_whole_when_the_row_above_it_is_cut_short() {
    let long = row(75.0, 660.0, "An item that is as long as a row of running text is");
    let bullets = [660.0, 630.0].map(|y| row(68.0, y, "- ")).concat();
    let items = [long, row(75.0, 630.0, "Second one")].concat();
    let mut doc = text_page(&format!("{items}{bullets}"));
    let read = |doc: &Document| text::text_blocks(doc, 0).unwrap().iter().skip(1).map(|b| b.text.clone()).collect::<Vec<_>>();
    assert_eq!(read(&doc), ["- Second one"]);
    let style = BlockStyle { push_below: true, ids: true, ..BlockStyle::default() };
    text::rewrite_block(&mut doc, 0, 0, Some("- Short"), &style).unwrap();
    assert_eq!(read(&reopen(&doc)), ["- Second one"]);
}
