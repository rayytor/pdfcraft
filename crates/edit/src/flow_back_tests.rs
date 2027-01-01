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
    // A letter that can't be read, right before the row, is not of it.
    let unread = "/Span <</ActualText <FEFF>>> BDC BT 0.5 g /T1 10 Tf 1 0 0 1 72 700 Tm (a) Tj ET EMC";
    let doc = book(&[&format!("{unread} BT 0 g /T1 10 Tf 1 0 0 1 77 700 Tm (March projection) Tj ET")]);
    let lines = text::text_lines(&doc, 0).unwrap();
    assert!((lines[0].rect[0] - 77.0).abs() < 0.01, "{:?}", lines[0].rect);
}

/// The box of what moved on keeps the size that typed text gave it, and what was under it stands on its foot
/// once that text is gone. It is not of the box for that: what moved on comes back, and what was there before goes
/// up to where it was, not over the top of its page.
#[test]
fn what_stands_on_the_ground_of_a_moved_box_is_not_of_the_box() {
    let boxed = format!("0.9 g 60 40 300 60 re f 0 g {}", line(85.0, "A row in a box."));
    let first = format!("{} {} {boxed}", line(700.0, "First page."), line(160.0, "The row above."));
    let full = |name: &str| format!("{} {} {}", line(700.0, name), line(660.0, "Its second."), line(100.0, "Its foot."));
    let mut doc = book(&[&first, &full("Second"), &full("Third"), &full("Fourth")]);
    text::ids::label_page(&mut doc, 0, None).unwrap();
    let before = rows(&doc, 1);
    let until = text::first_band_start(&doc, 1).unwrap().unwrap();
    assert!(text::push_to_next_page_from(&mut doc, 0, Some(95.0)).unwrap());
    let blocks = text_blocks(&doc, 1).unwrap();
    let under = |i: &usize| before.iter().any(|r| blocks[*i].text.starts_with(&r.0));
    let targets: Vec<ObjectTarget> = (0..blocks.len()).filter(under).map(|index| ObjectTarget { kind: ObjectKind::Text, index }).collect();
    objects::move_objects(&mut doc, 1, &targets, [0.0, 30.0]).unwrap();
    raise(&mut doc, "The row above", 60.0);
    assert!(text::pull_from_next_page_until(&mut doc, 0, &until).unwrap());
    assert_eq!(rows(&doc, 0).len(), 3, "{:?}", rows(&doc, 0));
    let now = rows(&doc, 1);
    assert!(now.len() == 3 && now.iter().zip(&before).all(|(a, b)| a.0 == b.0 && (a.1 - b.1).abs() < 0.5), "{now:?} {before:?}");
}

/// A browser's ground of a table cell, a fill as large as the page in a small clip, that an overflow moved here
/// ends anywhere on the page: it holds nothing back when rows above it are deleted.
#[test]
fn a_ground_as_large_as_the_page_holds_back_nothing() {
    let ground = "q 72 665 100 50 re W n 1 0 0 1 0 645 cm 0.9 g 0 0 612 792 re f Q 0 g";
    let long = format!("{} {} {}", line(700.0, "A row of words"), line(688.0, "then another one"), line(676.0, "and the last."));
    let mut doc = book(&[&format!("{ground} {long} {} {}", line(652.0, "Right under."), line(628.0, "Farther down."))]);
    let before = rows(&doc, 0);
    let was = text_blocks(&doc, 0).unwrap()[0].editor_text.clone();
    set_text(&mut doc, 0, 0, was.rsplit_once('\n').unwrap().0);
    let now = rows(&doc, 0);
    let rise = |from: usize| now[now.len() - from].1 - before[before.len() - from].1;
    assert!(rise(2) > 5.0 && (rise(1) - rise(2)).abs() < 0.1, "{now:?} {before:?}");
}

/// The label of an entry in a list of references goes up with the entry, far as it is from the label above.
#[test]
fn the_label_in_the_margin_moves_with_its_entry() {
    let tops = [(700.0, 1), (640.0, 2), (580.0, 3)];
    let row = |x: f64, y: f64, text: &str| format!("BT /F1 10 Tf 1 0 0 1 {x} {y} Tm ({text}) Tj ET ");
    // The labels are drawn first, each in a clip of its own, as a browser draws the cells of a table.
    // The entry that is made shorter has none.
    let labels: String =
        tops[1..].iter().map(|(y, n)| format!("q 90 {} 50 60 re W n {} Q ", y - 50.0, row(96.0, *y, &format!("[REFS{n}]")))).collect();
    let entries = tops.iter().flat_map(|(y, n)| (0..4).map(move |i| (y - 12.0 * i as f64, n, i)));
    let entries: String = entries.map(|(y, n, i)| row(146.0, y, &format!("Entry {n} has a row {i} that is as long as any"))).collect();
    let mut doc = text_page(&format!("{labels} {entries}"));
    let first = text_blocks(&doc, 0).unwrap().iter().position(|b| b.text.starts_with("Entry 1")).unwrap();
    let was = text_blocks(&doc, 0).unwrap()[first].reflow_text.clone();
    set_text(&mut doc, 0, first, was[..was.rfind("Entry 1").unwrap()].trim_end());
    let lines = text::text_lines(&doc, 0).unwrap();
    let at = |text: &str| lines.iter().find(|l| l.text.starts_with(text)).unwrap().rect[1];
    assert!(at("Entry 3") > 585.0, "{}", at("Entry 3"));
    for n in 2..4 {
        assert!(
            (at(&format!("[REFS{n}]")) - at(&format!("Entry {n}"))).abs() < 0.5,
            "{n}: {} {}",
            at(&format!("[REFS{n}]")),
            at(&format!("Entry {n}"))
        );
    }
}

/// Text that went over two pages comes back from the second only once the first has given up its part. It stands as
/// far under what was above it as it did: the page it came over remembers how far that was.
#[test]
fn what_went_on_over_two_pages_comes_back_as_far_under_the_rest() {
    let row = |(y, name): &(f64, &str)| line(*y, name);
    let first: String = [(700.0, "First page."), (140.0, "Above."), (80.0, "One."), (-10.0, "Two."), (-60.0, "Three.")].iter().map(row).collect();
    let full = |name: &str| format!("{} {} {}", line(700.0, name), line(650.0, "Its second."), line(100.0, "Its foot."));
    let mut doc = book(&[&first, &full("Second"), &full("Third"), &full("Fourth")]);
    text::ids::label_page(&mut doc, 0, None).unwrap();
    let before = rows(&doc, 0);
    let starts: Vec<String> = [1, 2].iter().map(|p| text::first_band_start(&doc, *p).unwrap().unwrap()).collect();
    assert!(text::push_to_next_page_from(&mut doc, 0, Some(95.0)).unwrap());
    // Words typed over "One." take the rest down.
    let typed = (0..text_blocks(&doc, 1).unwrap().len()).filter(|i| text_blocks(&doc, 1).unwrap()[*i].text != "2");
    let targets: Vec<ObjectTarget> = typed.map(|index| ObjectTarget { kind: ObjectKind::Text, index }).collect();
    objects::move_objects(&mut doc, 1, &targets, [0.0, -490.0]).unwrap();
    assert!(text::push_to_next_page_from(&mut doc, 1, Some(95.0)).unwrap());
    assert_eq!((rows(&doc, 0).len(), rows(&doc, 1).len()), (2, 2), "{:?}", rows(&doc, 1));
    raise(&mut doc, "Above", 200.0);
    assert!(text::pull_from_next_page_until(&mut doc, 0, &starts[0]).unwrap());
    assert!(text::pull_from_next_page_until(&mut doc, 1, &starts[1]).unwrap());
    assert!(text::pull_from_next_page_until(&mut doc, 0, &starts[0]).unwrap());
    let now = rows(&doc, 0);
    assert!(now.len() == 5 && (now[3].1 - now[4].1 - before[3].1 + before[4].1).abs() < 0.5, "{now:?} {before:?}");
}
