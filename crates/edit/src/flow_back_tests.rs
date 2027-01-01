//! What was typed is deleted again (Dokuman, `text/pull.rs`): both pages come back as they were, each
//! paragraph whole and where it stood.

use super::pull::{book, line, rows};
use super::*;

/// Types `to` in the place of the whole text of paragraph `block`, as Dokuman does.
fn set_text(doc: &mut Document, page: usize, block: usize, to: &str) {
    let style = BlockStyle { ids: true, paragraphs: true, push_below: true, ..BlockStyle::default() };
    text::rewrite_block(doc, page, block, Some(to), &style).unwrap();
}

/// A standard's keyword in bold is drawn after all the rest of the page. The edit keeps it and writes the
/// text on both sides of it anew, and the paragraph's rows are still one paragraph.
#[test]
fn a_row_with_a_bold_word_drawn_later_stays_in_its_paragraph_when_the_next_row_grows() {
    let content = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (Rows that open the page and are as wide as its column of text is, as all of the rest are, or) Tj 0 -13 Td (the next ones are.) Tj \
                   0 -24 Td [(A server must not send the field in) -1500 (response with a code of one or of two, and a) ] TJ \
                   0 -13 Td (server ) Tj 50 0 Td (send the field in any response with a code of three to requests it has) Tj -50 -13 Td (not seen yet.) Tj ET \
                   BT /F2 9 Tf 1 0 0 1 234 663 Tm (ab) Tj 1 0 0 1 104 650 Tm (ab) Tj ET";
    let mut doc = text_page(content);
    let at = |doc: &Document| -> Vec<usize> {
        let blocks = text_blocks(doc, 0).unwrap();
        blocks.iter().enumerate().filter(|(_, b)| b.text.contains("A server must") || b.text.contains("not seen yet")).map(|(i, _)| i).collect()
    };
    let found = at(&doc);
    assert_eq!(found.len(), 1);
    let was = text_blocks(&doc, 0).unwrap()[found[0]].reflow_text.clone();
    let more = " and it goes on with words that are typed after it".repeat(4);
    for to in [format!("{was} One"), was.replace("server ab", "server that is new ab"), format!("{was}{more}"), was.clone()] {
        let now = at(&doc);
        set_text(&mut doc, 0, now[0], &to);
        assert_eq!(at(&doc).len(), 1, "{to}: {:#?}", text_blocks(&doc, 0).unwrap().iter().map(|b| b.text.clone()).collect::<Vec<_>>());
    }
}

/// Takes `text` of page 0 up by `by` points: something above it was deleted.
fn raise(doc: &mut Document, text: &str, by: f64) {
    let at = text_blocks(doc, 0).unwrap().iter().position(|b| b.text.starts_with(text)).unwrap();
    objects::move_objects(doc, 0, &[ObjectTarget { kind: ObjectKind::Text, index: at }], [0.0, by]).unwrap();
}

/// A table goes on over two pages, its head on both: what comes back stops at the second page's own head,
/// not at the one that had moved there.
#[test]
fn a_table_whose_head_stands_on_both_pages_comes_back_up_to_the_second_head() {
    let head = |y: f64| line(y, "Method Safe Idempotent");
    let first = format!("{} {} {} {}", line(700.0, "First page."), line(140.0, "The row above."), head(90.0), line(60.0, "GET yes yes"));
    let second = format!("{} {} {}", head(700.0), line(670.0, "HEAD yes yes"), line(100.0, "The foot of the second."));
    let full = |name: &str| format!("{} {}", line(700.0, name), line(100.0, "Its foot."));
    let mut doc = book(&[&first, &second, &full("Third"), &full("Fourth")]);
    text::ids::label_page(&mut doc, 0, None).unwrap();
    let before = [rows(&doc, 0), rows(&doc, 1)];
    let until = text::first_band_start(&doc, 1).unwrap().unwrap();
    assert!(text::push_to_next_page_from(&mut doc, 0, Some(95.0)).unwrap());
    assert_eq!((rows(&doc, 0).len(), rows(&doc, 1).len()), (2, 5));
    raise(&mut doc, "The row above", 48.0);
    assert!(text::pull_from_next_page_until(&mut doc, 0, &until).unwrap());
    let now = rows(&doc, 0);
    assert_eq!(now.iter().map(|r| r.0.clone()).collect::<Vec<_>>(), before[0].iter().map(|r| r.0.clone()).collect::<Vec<_>>());
    assert!(now.iter().zip(&before[0]).skip(1).all(|(a, b)| (a.1 - b.1 - 48.0).abs() < 0.5), "{now:?}");
    let now = rows(&doc, 1);
    assert_eq!(now.len(), before[1].len(), "{now:?}");
    assert!(now.iter().zip(&before[1]).all(|(a, b)| a.0 == b.0 && (a.1 - b.1).abs() < 0.5), "{now:?}");
}

/// The pages' widest rows start at other places once one has moved: what comes back is as far across as
/// it was.
#[test]
fn what_comes_back_stands_as_far_across_as_it_did() {
    let wide = |x: f64, y: f64, name: &str| {
        format!("BT /T1 10 Tf 1 0 0 1 {x} {y} Tm ({name} is a row that is about as wide as the page's column is) Tj ET ")
    };
    let first = format!("{} {} {}", wide(84.0, 700.0, "First"), wide(84.0, 112.0, "Above"), wide(72.0, 88.0, "Outer"));
    let others = format!("{} {}", wide(96.0, 700.0, "Second"), wide(96.0, 100.0, "Foot"));
    let mut doc = book(&[&first, &others, &others, &others]);
    text::ids::label_page(&mut doc, 0, None).unwrap();
    let left = |doc: &Document| text::text_lines(doc, 0).unwrap().into_iter().find(|l| l.text.starts_with("Outer")).map(|l| l.rect[0]);
    let before = left(&doc).unwrap();
    let until = text::first_band_start(&doc, 1).unwrap().unwrap();
    assert!(text::push_to_next_page_from(&mut doc, 0, Some(95.0)).unwrap());
    assert_eq!(left(&doc), None);
    raise(&mut doc, "Above", 24.0);
    assert!(text::pull_from_next_page_until(&mut doc, 0, &until).unwrap());
    assert!((left(&doc).unwrap() - before).abs() < 0.5, "{:?} {before}", left(&doc));
}

/// All that had moved on is deleted on the next page: what was under it stands as high as it did, not lower
/// by the gap that was between the two.
#[test]
fn the_next_page_is_as_high_as_it_was_when_what_moved_there_is_deleted() {
    let first = format!("{} {} {}", line(700.0, "First page."), line(140.0, "The row above."), line(60.0, "One row too many."));
    let full = |name: &str| format!("{} {} {}", line(700.0, name), line(660.0, "Its second."), line(100.0, "Its foot."));
    let mut doc = book(&[&first, &full("Second"), &full("Third"), &full("Fourth")]);
    text::ids::label_page(&mut doc, 0, None).unwrap();
    let before = rows(&doc, 1);
    let until = text::first_band_start(&doc, 1).unwrap().unwrap();
    assert!(text::push_to_next_page_from(&mut doc, 0, Some(95.0)).unwrap());
    assert!(text::text_is_away(&doc, 0));
    let moved = text_blocks(&doc, 1).unwrap().iter().position(|b| b.text.starts_with("One row")).unwrap();
    text::delete_blocks(&mut doc, 1, &[moved]).unwrap();
    assert!((rows(&doc, 1)[0].1 - before[0].1).abs() > 5.0, "{:?}", rows(&doc, 1));
    assert!(text::pull_from_next_page_until(&mut doc, 0, &until).unwrap());
    let now = rows(&doc, 1);
    assert!(now.len() == before.len() && now.iter().zip(&before).all(|(a, b)| a.0 == b.0 && (a.1 - b.1).abs() < 0.5), "{now:?} {before:?}");
    assert!(!text::text_is_away(&doc, 0));
}

/// What moved away leaves its clips behind, with nothing in them. One of them by the page number is no rule
/// that the pages repeat: a shape at its place on the next page is that page's text, and moves on.
#[test]
fn an_empty_clip_by_the_page_number_is_nothing_the_pages_repeat() {
    let shape = "60 52 480 14";
    let full = |name: &str| format!("{} {}", line(700.0, name), line(100.0, "Its foot."));
    let first = format!("q {shape} re W n Q {}", full("First"));
    let second = format!("0.9 g {shape} re f 0 g {} {}", full("Second"), line(56.0, "A row in a shade."));
    let mut doc = book(&[&first, &second, &full("Third"), &full("Fourth")]);
    assert!(text::push_to_next_page_from(&mut doc, 1, Some(95.0)).unwrap());
    assert!(text::page_drawings(&doc, 1).unwrap().is_empty(), "{:?}", text::page_drawings(&doc, 1).unwrap().len());
    assert_eq!(text::page_drawings(&doc, 2).unwrap().len(), 1);
}

/// A row that opens with an em space, which a rewrite draws from another font as a run of its own: the space is
/// read as part of the row. Left out, the row began after it, and each rewrite of its text, which has the
/// space, set the letters an em further in.
#[test]
fn a_wide_space_drawn_by_itself_opens_the_row_after_it() {
    let space = "/Span <</ActualText <FEFF2003>>> BDC BT 0.5 g /T1 10 Tf 1 0 0 1 72 700 Tm ( ) Tj ET EMC";
    for (at, opens) in [(77.0, true), (90.0, false)] {
        let doc = book(&[&format!("{space} BT 0 g /T1 10 Tf 1 0 0 1 {at} 700 Tm (March projection) Tj ET")]);
        let lines = text::text_lines(&doc, 0).unwrap();
        let first = &lines[0];
        assert_eq!(first.text.starts_with('\u{2003}'), opens, "{at}: {:?}", first.text);
        assert!((first.rect[0] - if opens { 72.0 } else { at }).abs() < 0.01, "{at}: {:?}", first.rect);
        assert_eq!(first.char_x.len(), first.text.chars().count());
    }
}
