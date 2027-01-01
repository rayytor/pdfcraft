//! Text that overflows a page flows to the next and comes back (Dokuman, `text/pull.rs`): with its
//! paragraph numbers and settings, as the paragraphs it was, and never over other text.

use super::pull::{book, column, inks, line, rows};
use super::*;
use crate::text::Onward;

const FULL: [&str; 2] = ["First row on the page.", "Last row on the page."];

/// A page whose text goes from 700 down to 100.
fn full(name: &str) -> String {
    format!("{} {}", line(700.0, &format!("{name}: {}", FULL[0])), line(100.0, &format!("{name}: {}", FULL[1])))
}

/// A paragraph of `count` rows, 12 apart, from `top` down.
fn paragraph(top: f64, name: &str, count: usize) -> String {
    let rows: Vec<String> = (0..count).map(|i| format!("({name} row {i} of a paragraph that is as wide as all its rows) Tj T*")).collect();
    format!("BT /T1 10 Tf 12 TL 72 {top} Td {} ET", rows.join(" "))
}

/// The paragraphs of a page: number, number of rows, lower edge, top down.
fn blocks(doc: &Document, page: usize) -> Vec<(Option<u64>, usize, f64)> {
    let mut all: Vec<_> =
        text::text_blocks(doc, page).unwrap().into_iter().filter(|b| b.text.trim().len() > 2).map(|b| (b.id, b.rows.len(), b.rect[1])).collect();
    all.sort_by(|a, b| b.2.total_cmp(&a.2));
    all
}

fn set_page(doc: &mut Document, page: usize, key: &str, value: Object) {
    let obj = pdfcraft_model::pages(doc)[page].obj;
    doc.update_dict(obj, |d| d.set(key.as_bytes().to_vec(), value)).unwrap();
}

fn numbers(values: [i64; 4]) -> Object {
    Object::Array(values.map(Object::Int).to_vec())
}

fn stays(onward: Onward) -> &'static str {
    match onward {
        Onward::Stays(why) => why,
        other => panic!("{other:?}"),
    }
}

/// A page with a paragraph of ten rows of which the last five lie under where the pages end.
fn overflowing() -> Document {
    let first = format!("{} {}", line(700.0, "First page."), paragraph(148.0, "Long", 10));
    let mut doc = book(&[&first, &full("Second"), &full("Third"), &full("Fourth")]);
    text::ids::label_page(&mut doc, 0, None).unwrap();
    doc
}

#[test]
fn what_moves_on_keeps_its_number_and_settings_and_the_next_page_gets_numbers() {
    let mut first = full("First");
    first.push_str(&line(60.0, "One row too many on the page."));
    let mut doc = book(&[&first, &full("Second"), &full("Third")]);
    text::ids::label_page(&mut doc, 0, None).unwrap();
    let moved = blocks(&doc, 0).last().unwrap().0;
    assert!(moved.is_some());
    let at = text::text_blocks(&doc, 0).unwrap().iter().position(|b| b.id == moved).unwrap();
    let settings = text::paragraph_settings(&doc, 0, at).unwrap().expect("its settings");
    assert!(text::push_to_next_page_from(&mut doc, 0, Some(95.0)).unwrap());
    let doc = reopen(&doc);
    let there = blocks(&doc, 1);
    assert_eq!(there.len(), 3, "{there:?}");
    assert_eq!(there[0].0, moved);
    assert!(there.iter().all(|b| b.0.is_some()), "{there:?}");
    let at = text::text_blocks(&doc, 1).unwrap().iter().position(|b| b.id == moved).unwrap();
    assert_eq!(text::paragraph_settings(&doc, 1, at).unwrap(), Some(settings));
}

#[test]
fn a_page_without_numbers_gets_none_from_a_push() {
    let first = format!("{} {}", full("First"), line(60.0, "One row too many on the page."));
    let mut doc = book(&[&first, &full("Second"), &full("Third")]);
    assert!(text::push_to_next_page_from(&mut doc, 0, Some(95.0)).unwrap());
    for page in 0..2 {
        assert!(!streams(&doc, page).join("\n").contains("PCPara"));
    }
}

/// The two parts of a split paragraph share its number; the rows come back as one paragraph, as
/// far apart as they were, and the next page returns to where it was.
#[test]
fn a_split_paragraph_is_one_again_when_it_comes_back() {
    let mut doc = overflowing();
    let (before, below) = (blocks(&doc, 0), blocks(&doc, 1));
    let lowest = Some(95.0);
    assert!(text::push_to_next_page_from(&mut doc, 0, lowest).unwrap());
    let (head, tail) = (blocks(&doc, 0), blocks(&doc, 1));
    assert_eq!(head[1].0, tail[0].0, "{head:?} {tail:?}");
    assert_eq!(head[1].1 + tail[0].1, 10);
    assert!(head[1].2 > 94.0 && tail[0].1 >= 2);

    // The heading goes: there is room for all ten rows now.
    let heading = text::text_blocks(&doc, 0).unwrap().iter().position(|b| b.text.starts_with("First page")).unwrap();
    text::delete_blocks(&mut doc, 0, &[heading]).unwrap();
    let id = head[1].0;
    let at = text::text_blocks(&doc, 0).unwrap().iter().position(|b| b.id == id).unwrap();
    objects::move_objects(&mut doc, 0, &[ObjectTarget { kind: ObjectKind::Text, index: at }], [0.0, 200.0]).unwrap();
    assert!(text::pull_from_next_page_until(&mut doc, 0, "Second: First").unwrap());
    let doc = reopen(&doc);
    let back = blocks(&doc, 0);
    assert_eq!(back.len(), 1, "{back:?}");
    assert_eq!((back[0].0, back[0].1), (before[1].0, 10));
    assert!((back[0].2 - 200.0 - before[1].2).abs() < 0.5, "{back:?} {before:?}");
    for (now, was) in blocks(&doc, 1).iter().zip(&below) {
        assert!((now.2 - was.2).abs() < 0.5, "{now:?} {was:?}");
    }
}

/// How far a paragraph stood under the one above is kept when it moves on, and is the same when
/// it comes back, though farther than paragraphs on the page usually are.
#[test]
fn a_paragraph_comes_back_as_far_under_the_one_above_as_it_was() {
    let first = format!("{} {} {}", line(700.0, "First page."), line(160.0, "The one above it."), line(80.0, "The one that moves."));
    let mut doc = book(&[&first, &full("Second"), &full("Third")]);
    text::ids::label_page(&mut doc, 0, None).unwrap();
    let before = blocks(&doc, 0);
    assert!(text::push_to_next_page_from(&mut doc, 0, Some(95.0)).unwrap());
    assert_eq!(blocks(&doc, 0).len(), 2);
    let above = text::text_blocks(&doc, 0).unwrap().iter().position(|b| b.text.starts_with("The one above")).unwrap();
    objects::move_objects(&mut doc, 0, &[ObjectTarget { kind: ObjectKind::Text, index: above }], [0.0, 30.0]).unwrap();
    assert!(text::pull_from_next_page_until(&mut doc, 0, "Second: First").unwrap());
    let after = blocks(&doc, 0);
    assert_eq!(after.len(), 3);
    assert!((after[1].2 - after[2].2 - (before[1].2 - before[2].2)).abs() < 0.5, "{after:?} {before:?}");
}

/// A white sheet under a page's text (browsers print one) is no band that holds the whole page
/// together: the text flows over it, and the sheet stays.
#[test]
fn a_sheet_behind_the_text_stays_and_the_text_moves_on() {
    let sheet = "1 1 1 rg 40 50 520 680 re f 0 g ";
    let first = format!("{sheet}{} {}", full("First"), line(60.0, "One row too many on the page."));
    let mut doc = book(&[&first, &format!("{sheet}{}", full("Second")), &format!("{sheet}{}", full("Third"))]);
    assert!(text::push_to_next_page_from(&mut doc, 0, Some(95.0)).unwrap());
    let doc = reopen(&doc);
    assert_eq!(rows(&doc, 0).len(), 2);
    assert_eq!(rows(&doc, 1)[0].0, "One row too many on the page.");
    for page in 0..2 {
        let sheets: Vec<[f64; 4]> = text::page_drawings(&doc, page).unwrap().into_iter().map(|d| d.rect).collect();
        assert_eq!(sheets, [[40.0, 50.0, 560.0, 730.0]], "page {page}");
    }
}

/// The numbers before a list's items are no column beside them.
#[test]
fn a_list_with_its_numbers_apart_moves_on_row_by_row() {
    let items = format!("{} {}", column(72, "No", 50), column(130, "An item of the list that says more, in a wide row", 50));
    let mut doc = book(&[&format!("{items} {}", line(60.0, "One row too many.")), &full("Second"), &full("Third")]);
    assert!(text::push_to_next_page_from(&mut doc, 0, Some(95.0)).unwrap());
    let there = rows(&doc, 1);
    assert!(there.iter().any(|(t, _)| t == "One row too many."), "{there:?}");
    assert_eq!(rows(&doc, 0).len() + there.len(), 103);
}

/// A `TJ` that jumps back along its line shows text in two places; copied to the next page each part is as
/// far across as it was.
#[test]
fn text_shown_with_a_jump_keeps_its_places_when_it_moves() {
    let jump = "BT /T1 10 Tf 1 0 0 1 300 60 Tm [(Right part) 20000 (Left part)] TJ ET";
    let mut doc = book(&[&format!("{} {jump}", full("First")), &full("Second"), &full("Third")]);
    let places = |doc: &Document, page: usize| -> Vec<(String, i64)> {
        let mut all: Vec<(String, i64)> = text::text_lines(doc, page)
            .unwrap()
            .into_iter()
            .filter(|l| l.text.contains("part"))
            .map(|l| (l.text.trim().to_owned(), l.rect[0].round() as i64))
            .collect();
        all.sort();
        all
    };
    let before = places(&doc, 0);
    assert_eq!(before.len(), 2, "{before:?}");
    assert!(text::push_to_next_page_from(&mut doc, 0, Some(95.0)).unwrap());
    assert_eq!(places(&reopen(&doc), 1), before);
}

/// The next page has another size: what moves on lands at the top of its text, lined up with it.
#[test]
fn text_flows_to_a_page_of_another_size_into_its_own_frame() {
    let first = format!("{} {}", full("First"), line(60.0, "One row too many on the page."));
    let second = "BT /T1 10 Tf 1 0 0 1 150 500 Tm (The wide page.) Tj ET";
    let mut doc = book(&[&first, second, &full("Third"), &full("Fourth")]);
    set_page(&mut doc, 1, "MediaBox", numbers([0, 0, 800, 600]));
    assert_eq!(text::push_onward(&mut doc, 0, Some(95.0)).unwrap(), Onward::Moved);
    let doc = reopen(&doc);
    let there = rows(&doc, 1);
    assert_eq!(there[0].0, "One row too many on the page.");
    assert!((there[0].1 - 500.0).abs() < 0.5 && there[1].1 < 490.0, "{there:?}");
    let left = text::text_lines(&doc, 1).unwrap().into_iter().find(|l| l.text.starts_with("One row")).unwrap().rect[0];
    assert!((left - 150.0).abs() < 0.5, "{left}");
}

#[test]
fn text_wider_than_the_next_page_stays_and_says_so() {
    let wide = line(60.0, "One row too many on the page, and a good deal wider than the small page after it is.");
    let mut doc = book(&[&format!("{} {wide}", full("First")), "BT /T1 10 Tf 1 0 0 1 30 300 Tm (Small.) Tj ET", &full("Third"), &full("Fourth")]);
    set_page(&mut doc, 1, "MediaBox", numbers([0, 0, 200, 400]));
    let before = (streams(&doc, 0), streams(&doc, 1));
    assert!(stays(text::push_onward(&mut doc, 0, Some(95.0)).unwrap()).contains("too narrow"));
    assert_eq!((streams(&doc, 0), streams(&doc, 1)), before);
}

/// `/Rotate` turns the page, not the directions its text is written in: text drawn upright flows
/// down the page as it does on any other. Text that is turned itself stays.
#[test]
fn text_flows_between_turned_pages_when_it_is_drawn_upright() {
    let first = format!("{} {}", full("First"), line(60.0, "One row too many on the page."));
    let mut doc = book(&[&first, &full("Second"), &full("Third")]);
    for page in 0..3 {
        set_page(&mut doc, page, "Rotate", Object::Int(90));
    }
    assert_eq!(text::push_onward(&mut doc, 0, Some(95.0)).unwrap(), Onward::Moved);
    assert_eq!(rows(&reopen(&doc), 1)[0].0, "One row too many on the page.");

    let turned = "BT /T1 10 Tf 0 1 -1 0 300 200 Tm (Text that is turned with its page.) Tj ET";
    let mut doc = book(&[&first, turned, &full("Third")]);
    set_page(&mut doc, 1, "Rotate", Object::Int(90));
    assert!(stays(text::push_onward(&mut doc, 0, Some(95.0)).unwrap()).contains("turned"));
}

#[test]
fn a_form_says_why_text_stays() {
    let first = format!("{} {}", full("First"), line(60.0, "One row too many on the page."));
    let mut doc = book(&[&first, &full("Second"), &full("Third")]);
    let mut field = pdfcraft_cos::Dict::new();
    field.set(b"Subtype".to_vec(), Object::name("Widget"));
    field.set(b"Rect".to_vec(), numbers([72, 300, 200, 320]));
    let field = doc.add(Object::Dict(field));
    set_page(&mut doc, 1, "Annots", Object::Array(vec![Object::Ref(field)]));
    assert!(stays(text::push_onward(&mut doc, 0, Some(95.0)).unwrap()).contains("form"));
}

/// A next page in two columns as tall as the page can't pass on what a push would move off it.
#[test]
fn a_push_that_would_move_text_off_the_next_page_for_good_is_not_made() {
    let first = format!("{} {}", line(700.0, "First page."), paragraph(330.0, "Long", 30));
    let mut doc = book(&[&first, &format!("{} {}", column(72, "A row of text", 54), column(330, "A row of text", 54)), &full("Third")]);
    let mut field = pdfcraft_cos::Dict::new();
    field.set(b"Subtype".to_vec(), Object::name("Widget"));
    field.set(b"Rect".to_vec(), numbers([72, 300, 200, 320]));
    let field = doc.add(Object::Dict(field));
    // The third page is a form: the second page's text has nowhere to go.
    set_page(&mut doc, 2, "Annots", Object::Array(vec![Object::Ref(field)]));
    let before = (streams(&doc, 0), streams(&doc, 1));
    let why = stays(text::push_onward(&mut doc, 0, Some(95.0)).unwrap());
    assert!(why.contains("its own text can't go on"), "{why}");
    assert_eq!((streams(&doc, 0), streams(&doc, 1)), before);
}

/// A name in small capitals is drawn in pieces, and read as one row on one page and in pieces on
/// the next: it is the running header on both, and what flows lands under it.
#[test]
fn a_header_drawn_in_pieces_stays() {
    let header = |gap: u32| {
        format!(
            "BT /T1 10 Tf 1 0 0 1 72 740 Tm (Left head) Tj ET BT /T1 10 Tf 1 0 0 1 250 740 Tm (J) Tj /T1 7 Tf 1 0 0 1 {gap} 740 Tm (ACKSON) Tj ET"
        )
    };
    let first = format!("{} {} {}", header(255), full("First"), line(60.0, "One row too many on the page."));
    let mut doc = book(&[&first, &format!("{} {}", header(255), full("Second")), &format!("{} {}", header(255), full("Third"))]);
    let heads = |doc: &Document| -> Vec<(String, f64)> { rows(doc, 1).into_iter().filter(|(_, y)| *y > 730.0).collect() };
    let before = heads(&doc);
    assert!(text::push_to_next_page_from(&mut doc, 0, Some(95.0)).unwrap());
    assert_eq!(heads(&doc), before);
    assert!((rows(&doc, 1)[before.len()].1 - 700.0).abs() < 0.5);
}

/// Browsers draw a rule, and the ground of a box, as a fill as large as the page in a clip of its
/// size. The rule by the page number stays though text overflows under it, and the ground goes
/// on with the text it lies behind.
#[test]
fn fills_as_large_as_the_page_go_by_the_clip_they_show_in() {
    let fill = |clip: &str| format!("q {clip} re W n 0.2 g 0 0 600 800 re f Q ");
    let rule = fill("50 54 500 1");
    let ground = fill("60 72 480 18");
    let first = format!("{rule}{ground}{} {}", full("First"), line(78.0, "In a box of its own."));
    let others: Vec<String> = ["Second", "Third", "Fourth"].iter().map(|n| format!("{rule}{}", full(n))).collect();
    let mut doc = book(&[&first, &others[0], &others[1], &others[2]]);
    assert!(inks(&doc, 0, [450.0, 75.0, 530.0, 88.0]) && inks(&doc, 0, [100.0, 53.0, 200.0, 56.0]));
    assert!(text::push_to_next_page_from(&mut doc, 0, Some(95.0)).unwrap());
    let doc = reopen(&doc);
    assert!(!inks(&doc, 0, [60.0, 72.0, 540.0, 90.0]), "the ground stayed behind");
    let row = rows(&doc, 1).into_iter().find(|(t, _)| t == "In a box of its own.").unwrap().1;
    assert!(inks(&doc, 1, [450.0, row - 3.0, 530.0, row + 8.0]), "the ground did not go along");
    for page in 0..2 {
        assert!(inks(&doc, page, [100.0, 53.0, 200.0, 56.0]), "page {page} lost its rule");
    }
}

/// The same when the next page overflows in turn, past its own page number.
#[test]
fn the_rule_by_the_page_number_stays_when_text_goes_on_over_several_pages() {
    let rule = "q 50 54 500 1 re W n 0.2 g 0 0 600 800 re f Q ";
    let rows_of = |name: &str| format!("{rule}{}", column(72, &format!("{name} is a page that is full of rows of text"), 51));
    let first = format!("{rule}{}", column(72, "Long is a page that has too many rows of text", 62));
    let mut doc = book(&[&first, &rows_of("Second"), &rows_of("Third"), &rows_of("Fourth"), &rows_of("Fifth")]);
    text::ids::label_page(&mut doc, 0, None).unwrap();
    for page in 0..3 {
        assert!(text::push_to_next_page_from(&mut doc, page, Some(97.0)).unwrap(), "page {page}");
    }
    let doc = reopen(&doc);
    for page in 0..4 {
        assert!(inks(&doc, page, [100.0, 53.0, 200.0, 56.0]), "page {page} lost its rule");
    }
}
