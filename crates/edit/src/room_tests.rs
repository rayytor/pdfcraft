//! How far a paragraph of one row grows to the right (`text/room.rs`), and where its rows break.

use super::pull::{book, line, rows};
use super::*;

/// Types `text` in the place of the whole text of the paragraph that starts with `start`, twice: the second time
/// it has several rows, and goes by the settings it was given the first time.
fn type_in(doc: &mut Document, start: &str, text: &str) -> Vec<(String, f64)> {
    let style = BlockStyle { ids: true, paragraphs: true, push_below: true, ..BlockStyle::default() };
    for more in ["", " and some more words typed after these"] {
        let blocks = text::text_blocks(doc, 0).unwrap();
        let at = blocks.iter().position(|b| b.editor_text.starts_with(start)).unwrap();
        text::rewrite_block(doc, 0, at, Some(&format!("{text}{more}")), &style).unwrap();
    }
    rows(doc, 0)
}

/// Where the rows that are not in `others` end.
fn rights(doc: &Document, others: &[&str]) -> Vec<f64> {
    let lines = text::text_lines(doc, 0).unwrap();
    lines.iter().filter(|l| l.text.trim().len() > 2 && !others.iter().any(|o| l.text.contains(o))).map(|l| l.rect[2]).collect()
}

const LONG: &str = "Cell one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen";

#[test]
fn a_row_in_a_table_cell_wraps_at_the_side_of_its_cell() {
    // Drawn as one path of four lines, or as one box for each cell.
    let grid = "70 600 m 70 630 l 200 600 m 200 630 l 400 600 m 400 630 l 70 600 m 400 600 l S";
    let boxes = "70 600 130 30 re S 200 600 200 30 re S";
    for drawn in [grid, boxes] {
        let mut doc = book(&[&format!("{drawn} {} {}", line(615.0, "Cell one"), line(300.0, "Far below."))]);
        type_in(&mut doc, "Cell", LONG);
        let rights = rights(&doc, &["Far below"]);
        assert!(rights.len() > 3 && rights.iter().all(|r| *r <= 200.0), "{drawn}: {rights:?}");
    }
}

#[test]
fn a_row_wraps_before_the_text_on_its_line() {
    let beside = "BT /T1 10 Tf 1 0 0 1 320 615 Tm (Beside) Tj ET";
    let mut doc = book(&[&format!("{} {beside} {}", line(615.0, "Cell one"), line(300.0, "Far below."))]);
    type_in(&mut doc, "Cell", LONG);
    let rights = rights(&doc, &["Far below", "Beside"]);
    assert!(rights.len() > 1 && rights.iter().all(|r| *r <= 320.0), "{rights:?}");
    assert_eq!(text::runs_over_others(&doc, 0).unwrap(), 0);
}

/// A highlight painted right behind a heading is no box that it has to stay in.
#[test]
fn a_row_with_a_highlight_behind_it_grows_past_it() {
    let mut doc = book(&[&format!("1 1 0 rg 72 612 40 12 re f 0 g {} {}", line(615.0, "Cell one"), line(300.0, "Far below."))]);
    type_in(&mut doc, "Cell", LONG);
    assert!(rights(&doc, &["Far below"]).iter().any(|r| *r > 400.0));
}

/// A heading set in from the column under it: its next rows begin at the column's edge and have more room than
/// its first. They break between words all the same.
#[test]
fn a_row_that_begins_left_of_the_first_breaks_between_words() {
    let body = |y: f64| line(y, &"many words of body text ".repeat(4).trim_end().to_owned());
    let heading = "BT /T1 10 Tf 1 0 0 1 150 700 Tm (A heading) Tj ET";
    let doc = book(&[&format!("{heading} {} {} {}", body(660.0), body(648.0), body(636.0))]);
    let words = "A heading of any of the words that go on and on over its own row to be set on three or four rows in all before it ends at last \
                 as it has to";
    let style = BlockStyle { push_below: true, ..BlockStyle::default() };
    for cut in 0..8 {
        let mut doc = doc.clone();
        let text = format!("A {} {} {words}", "x".repeat(cut + 1), &words[2..]);
        text::rewrite_block(&mut doc, 0, 0, Some(&text), &style).unwrap();
        let set: Vec<String> = rows(&doc, 0).into_iter().map(|r| r.0).filter(|t| !t.contains("body text")).collect();
        let whole: Vec<&str> = set.iter().flat_map(|r| r.split_whitespace()).collect();
        assert_eq!(whole, text.split_whitespace().collect::<Vec<_>>(), "{set:?}");
        assert!(set.len() > 2, "{set:?}");
    }
}
