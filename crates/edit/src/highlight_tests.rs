//! Highlights (Dokuman): a box filled in a colour right before the words drawn over it, as a
//! browser draws a `<mark>`, goes with those words. Deleting them deletes it, editing the text
//! around them draws it again behind them where they are now, and a box that is not a highlight
//! (white, or a table cell's shading wider than its words) is left alone.

use super::*;

/// "Plain words " in Helvetica 12 from x 72, then "marked" over a yellow box, as one paragraph.
/// "Plain words " is 65.352 wide, "marked" 40.008.
fn marked_page(fill: &str, width: f64) -> Document {
    text_page(&format!(
        "BT /F1 12 Tf 72 700 Td (Plain words ) Tj ET\n{fill} rg 137.352 697 {width} 14 re f 0 g\nBT /F1 12 Tf 137.352 700 Td (marked) Tj ET"
    ))
}

/// The boxes filled in yellow on page 1, as `[x0, y0, x1, y1]`.
fn yellow_boxes(doc: &Document) -> Vec<[f64; 4]> {
    let mut out = Vec::new();
    for content in streams(doc, 0) {
        let (mut numbers, mut colour, mut pending): (Vec<f64>, Vec<f64>, Option<[f64; 4]>) = (Vec::new(), Vec::new(), None);
        for token in content.split_whitespace() {
            if let Ok(v) = token.parse::<f64>() {
                numbers.push(v);
                continue;
            }
            match token {
                "rg" => colour = numbers.clone(),
                "re" if numbers.len() >= 4 => {
                    let [x, y, w, h] = [0, 1, 2, 3].map(|k| numbers[numbers.len() - 4 + k]);
                    pending = Some([x.min(x + w), y.min(y + h), x.max(x + w), y.max(y + h)]);
                }
                "f" => {
                    if let Some(rect) = pending.take().filter(|_| colour.len() == 3 && colour == [1.0, 1.0, 0.0]) {
                        out.push(rect);
                    }
                }
                _ => {}
            }
            numbers.clear();
        }
    }
    out
}

fn marked_line(doc: &Document) -> Option<text::TextLine> {
    text::text_lines(doc, 0).unwrap().into_iter().find(|l| l.text.contains("marked"))
}

#[test]
fn a_box_behind_words_is_their_highlight() {
    let doc = marked_page("1 1 0", 40.008);
    let marked = marked_line(&doc).expect("the marked word");
    assert_eq!(marked.text, "marked", "the highlighted word is a run of its own");
    assert_eq!(marked.highlight.map(|h| h.color), Some([1.0, 1.0, 0.0]));
    let plain = text::text_lines(&doc, 0).unwrap().into_iter().find(|l| l.text.starts_with("Plain")).unwrap();
    assert_eq!(plain.highlight, None);
    assert_eq!(text::text_blocks(&doc, 0).unwrap().len(), 1, "and still one paragraph with the words before it");
}

#[test]
fn deleting_highlighted_words_deletes_their_highlight() {
    let mut doc = marked_page("1 1 0", 40.008);
    text::rewrite_block(&mut doc, 0, 0, Some("Plain words"), &text::BlockStyle::default()).unwrap();
    for d in [&doc, &reopen(&doc)] {
        assert!(yellow_boxes(d).is_empty(), "no yellow is left: {:?}", yellow_boxes(d));
        assert_eq!(text::text_blocks(d, 0).unwrap()[0].text, "Plain words");
    }
}

#[test]
fn a_highlight_stays_behind_its_words_as_the_text_before_them_changes() {
    let mut doc = marked_page("1 1 0", 40.008);
    text::rewrite_block(&mut doc, 0, 0, Some("Some more plain words marked"), &text::BlockStyle::default()).unwrap();
    for d in [&doc, &reopen(&doc)] {
        let boxes = yellow_boxes(d);
        assert_eq!(boxes.len(), 1, "one yellow box: {boxes:?}");
        let marked = marked_line(d).expect("the marked word");
        assert!(marked.highlight.is_some(), "the word is highlighted still");
        let [x0, y0, x1, y1] = boxes[0];
        assert!(
            (x0 - marked.rect[0]).abs() < 0.5 && (x1 - marked.rect[2]).abs() < 0.5,
            "the box is under the word: {:?} {:?}",
            boxes[0],
            marked.rect
        );
        assert!((y0 - 697.0).abs() < 0.01 && (y1 - 711.0).abs() < 0.01, "as tall as it was: {:?}", boxes[0]);
        let plain = text::text_lines(d, 0).unwrap().into_iter().find(|l| l.text.starts_with("Some")).unwrap();
        assert_eq!(plain.highlight, None, "the words before it are not");
    }
}

#[test]
fn white_boxes_and_wide_shading_are_no_highlight() {
    // White covers what is under it.
    let doc = marked_page("1 1 1", 40.008);
    assert_eq!(marked_line(&doc).and_then(|l| l.highlight), None);
    // A cell's shading reaching far past its word.
    let doc = marked_page("1 1 0", 200.0);
    assert_eq!(marked_line(&doc).and_then(|l| l.highlight), None);
    let mut edited = doc.clone();
    text::rewrite_block(&mut edited, 0, 0, Some("Plain words"), &text::BlockStyle::default()).unwrap();
    assert_eq!(yellow_boxes(&edited).len(), 1, "and it stays when the word goes");
}
