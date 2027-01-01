//! A document written from a blank page, as a word processor's user types it (Dokuman sends these
//! edits): paragraphs typed one after another, formatted while they are typed.

use crate::{BlockStyle, DocId, Edit, FontFamily, RangeStyle, Session, TextAlign};

const A4: [f64; 2] = [595.28, 841.89];
const MARGIN: f64 = 72.0;
const WIDTH: f64 = A4[0] - 2.0 * MARGIN;

/// A blank A4 page with the first paragraph typed on it in 12 pt Helvetica.
fn new_document(text: &str) -> (Session, DocId) {
    let mut s = Session::default();
    let blank = s.create_blank(A4[0], A4[1], 1).unwrap();
    let id = s.open("new.pdf", None, blank, None).unwrap();
    s.apply(id, Edit::SetPageMargins { pages: vec![0], margins: [MARGIN; 4] }).unwrap();
    s.apply(
        id,
        Edit::CreateTextBlock {
            page: 0,
            rect: [MARGIN, MARGIN, A4[0] - MARGIN, A4[1] - MARGIN],
            text: text.into(),
            style: BlockStyle {
                family: Some((FontFamily::Helvetica, false, false)),
                size: Some(12.0),
                width: Some(WIDTH),
                push_below: true,
                list_item: true,
                ..Default::default()
            },
        },
    )
    .unwrap();
    (s, id)
}

/// What the window sends for text typed into paragraph `block`.
fn typed(s: &mut Session, id: DocId, block: usize, text: &str, style: BlockStyle) {
    let style = BlockStyle { width: Some(WIDTH), push_below: true, list_item: true, paragraphs: text.contains('\n'), ..style };
    s.apply(id, Edit::EditTextBlock { page: 0, block, text: text.into(), style }).unwrap_or_else(|e| panic!("{text:?}: {e}"));
}

/// The right ends of the rows of paragraph `block`, top down.
fn row_ends(s: &Session, id: DocId, block: usize) -> Vec<f64> {
    let doc = s.get(id).unwrap();
    let lines = doc.text_lines(0);
    let blocks = doc.text_blocks(0);
    blocks[block].rows.iter().map(|row| row.iter().map(|i| lines[*i].rect[2]).fold(f64::MIN, f64::max)).collect()
}

const REPORT: &str = "The quarterly report covers the work of the team over the last three months, with the results of each project and the plans for the next quarter.";

/// Justify, then Enter at the end and a second paragraph: each step is applied, and the first
/// paragraph's rows but its last reach the right margin.
#[test]
fn a_justified_paragraph_takes_a_line_end_and_the_paragraph_typed_after_it() {
    let (mut s, id) = new_document(REPORT);
    let justify = || BlockStyle { align: Some(TextAlign::Justify), ..Default::default() };
    typed(&mut s, id, 0, REPORT, justify());
    typed(&mut s, id, 0, &format!("{REPORT}\n"), justify());
    typed(&mut s, id, 0, &format!("{REPORT}\nSecond paragraph"), BlockStyle { rows_made: 1, ..justify() });
    let doc = s.get(id).unwrap();
    let texts: Vec<String> = doc.text_blocks(0).iter().map(|b| b.text.clone()).collect();
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(texts[1].contains("Second paragraph"), "{texts:?}");
    let ends = row_ends(&s, id, 0);
    assert!(ends.len() >= 2, "{ends:?}");
    let right = A4[0] - MARGIN;
    assert!(ends[..ends.len() - 1].iter().all(|e| (e - right).abs() < 1.0), "rows end at {ends:?}, the margin is at {right}");
}

/// A paragraph with a bold phrase in it is justified too (it was refused: "justification of
/// mixed-style existing paragraphs is not supported").
#[test]
fn a_paragraph_with_a_bold_phrase_is_justified() {
    let (mut s, id) = new_document(REPORT);
    typed(
        &mut s,
        id,
        0,
        REPORT,
        BlockStyle { ranges: vec![RangeStyle { range: 4..13, bold: Some(true), ..Default::default() }], ..Default::default() },
    );
    let before = row_ends(&s, id, 0);
    typed(&mut s, id, 0, REPORT, BlockStyle { align: Some(TextAlign::Justify), ..Default::default() });
    let ends = row_ends(&s, id, 0);
    let right = A4[0] - MARGIN;
    assert!(ends.len() >= 2, "{ends:?}");
    assert!(ends[..ends.len() - 1].iter().all(|e| (e - right).abs() < 1.0), "rows end at {ends:?} (before: {before:?}), the margin is at {right}");
    let doc = s.get(id).unwrap();
    assert!(doc.text_blocks(0)[0].text.starts_with("The quarterly report"), "{:?}", doc.text_blocks(0)[0].text);
}

/// The rows of the page, top down: (baseline, top of the letters, bottom of the letters, size).
fn rows(s: &Session, id: DocId) -> Vec<(f64, f64, f64, f64)> {
    let doc = s.get(id).unwrap();
    let mut rows: Vec<(f64, f64, f64, f64)> = doc.text_lines(0).iter().map(|l| (l.baseline()[1], l.rect[3], l.rect[1], l.size)).collect();
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    rows
}

/// Three rows typed with Enter between them, then the middle one selected and made 24 pt (as the
/// window sends it): it moves down rather than up into the row above, and the row below moves
/// down to make room for it.
#[test]
fn a_row_made_larger_pushes_the_rows_apart() {
    let (mut s, id) = new_document("First row of text");
    for (block, text, rows_made) in [
        (0, "First row of text\n", 0),
        (0, "First row of text\nSecond row Big", 1),
        (1, "Second row Big\n", 0),
        (1, "Second row Big\nThird row of text", 1),
    ] {
        typed(&mut s, id, block, text, BlockStyle { rows_made, ..Default::default() });
    }
    let before = rows(&s, id);
    assert_eq!(before.len(), 3, "{before:?}");
    let big = RangeStyle { range: 0..14, size: Some(24.0), ..Default::default() };
    typed(&mut s, id, 1, "Second row Big", BlockStyle { ranges: vec![big], ..Default::default() });
    let after = rows(&s, id);
    assert_eq!(after.len(), 3, "{after:?}");
    // The first row stays; the large row's capitals start below its descenders, and the third
    // row's capitals below the large row's descenders.
    assert!((after[0].0 - before[0].0).abs() < 0.01, "{before:?} -> {after:?}");
    let descent = |r: (f64, f64, f64, f64)| r.0 - 0.2 * r.3;
    let capitals = |r: (f64, f64, f64, f64)| r.0 + 0.7 * r.3;
    assert!(capitals(after[1]) < descent(after[0]), "the large row reaches into the one above: {after:?}");
    assert!(capitals(after[2]) < descent(after[1]), "the row below runs into the large row: {after:?}");
}

/// The row under a row made larger keeps the room under the larger letters' descenders: its
/// capitals stay as far below them as a row's are below a row of its own size.
#[test]
fn the_row_under_a_larger_row_is_as_far_from_its_descenders_as_from_a_row_of_its_size() {
    let (mut s, id) = new_document("First row of text");
    for (block, text, rows_made) in [
        (0, "First row of text\n", 0),
        (0, "First row of text\nSecond row Big", 1),
        (1, "Second row Big\n", 0),
        (1, "Second row Big\nThird row of text", 1),
    ] {
        typed(&mut s, id, block, text, BlockStyle { rows_made, ..Default::default() });
    }
    let before = rows(&s, id);
    let clear = |upper: (f64, f64, f64, f64), lower: (f64, f64, f64, f64)| (upper.0 - 0.2 * upper.3) - (lower.0 + 0.7 * lower.3);
    let room = clear(before[0], before[1]);
    let big = RangeStyle { range: 0..14, size: Some(24.0), ..Default::default() };
    typed(&mut s, id, 1, "Second row Big", BlockStyle { ranges: vec![big], ..Default::default() });
    let after = rows(&s, id);
    assert!(
        clear(after[1], after[2]) >= room - 0.1,
        "{room} of room between 12 pt rows, {} under the large one: {after:?}",
        clear(after[1], after[2])
    );
}

const BODY: &str = "The project went well this quarter, and the team finished the three tasks it had planned, with time to spare for the review.";

/// A heading of one row, Enter, the heading made bold, and a paragraph typed on the empty row
/// under it in that later visit (the window sends its lines as paragraphs): two paragraphs, not one.
#[test]
fn a_paragraph_typed_after_a_one_row_heading_is_a_paragraph_of_its_own() {
    let (mut s, id) = new_document("Introduction");
    typed(&mut s, id, 0, "Introduction\n", BlockStyle::default());
    let bold = RangeStyle { range: 0..12, bold: Some(true), ..Default::default() };
    typed(&mut s, id, 0, "Introduction\n", BlockStyle { ranges: vec![bold.clone()], ..Default::default() });
    typed(&mut s, id, 0, &format!("Introduction\n{BODY}"), BlockStyle { ranges: vec![bold], ..Default::default() });
    let texts: Vec<String> = s.get(id).unwrap().text_blocks(0).iter().map(|b| b.text.clone()).collect();
    assert_eq!(texts, ["Introduction", BODY], "{texts:?}");
}

/// The heading under a title made larger is moved down (with a rise, set back after its row), and
/// keeps the one empty row an Enter gave it when it is then made bold; the paragraph typed on that
/// row, and made plain again, ends with no empty row of its own. A rewrite used to keep the
/// moved row's old empty-row marker beside the new one, so each one added an empty row (and the
/// window then no longer found the paragraph it was typing in).
#[test]
fn a_moved_heading_made_bold_keeps_its_empty_rows() {
    let title = "Quarterly Project Report";
    let (mut s, id) = new_document(title);
    let texts = |s: &Session| s.get(id).unwrap().text_blocks(0).iter().map(|b| b.reflow_text.clone()).collect::<Vec<_>>();
    let r = |range: std::ops::Range<usize>, bold: Option<bool>, size: Option<f64>| vec![RangeStyle { range, bold, size, ..Default::default() }];
    typed(&mut s, id, 0, &format!("{title}\n"), BlockStyle::default());
    typed(&mut s, id, 0, &format!("{title}\nIntroduction"), BlockStyle { rows_made: 1, ..Default::default() });
    typed(&mut s, id, 1, "Introduction\n", BlockStyle::default());
    typed(&mut s, id, 0, title, BlockStyle { ranges: r(0..24, Some(true), None), ..Default::default() });
    typed(&mut s, id, 0, title, BlockStyle { align: Some(TextAlign::Center), ranges: r(0..24, None, Some(22.0)), ..Default::default() });
    typed(&mut s, id, 1, "Introduction\n", BlockStyle { ranges: r(0..12, Some(true), None), ..Default::default() });
    assert_eq!(texts(&s), [title, "Introduction\n"]);
    typed(&mut s, id, 1, &format!("Introduction\n{BODY}"), BlockStyle::default());
    let body = texts(&s)[2].clone();
    assert!(!body.ends_with('\n'), "{body:?}");
    typed(&mut s, id, 2, &body, BlockStyle { ranges: r(0..body.len(), Some(false), None), ..Default::default() });
    assert_eq!(texts(&s)[2], body);
}

/// The baselines of the page's rows, top down, with their text.
fn baselines(s: &Session, id: DocId) -> Vec<(f64, String)> {
    let doc = s.get(id).unwrap();
    let mut rows: Vec<(f64, String)> = doc.text_lines(0).iter().map(|l| (l.baseline()[1], l.text.clone())).collect();
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    rows
}

/// Two Enters after a paragraph, a heading, one Enter and the paragraph under it: the heading is
/// one empty row below the paragraph above, and the paragraph right under the heading. The
/// empty row typed with Enter was taken for the gap the page sets between its paragraphs, and
/// every paragraph typed after it was set that far apart once more (two rows, then three).
#[test]
fn an_empty_row_typed_with_enter_is_no_gap_between_paragraphs() {
    let (mut s, id) = new_document(REPORT);
    typed(&mut s, id, 0, &format!("{REPORT}\n"), BlockStyle::default());
    typed(&mut s, id, 0, &format!("{REPORT}\n\n"), BlockStyle { rows_made: 1, ..Default::default() });
    typed(&mut s, id, 0, &format!("{REPORT}\n\nProgress"), BlockStyle { rows_made: 2, ..Default::default() });
    let heading = s.get(id).unwrap().text_blocks(0).len() - 1;
    typed(&mut s, id, heading, "Progress\n", BlockStyle::default());
    typed(&mut s, id, heading, "Progress\nDuring the quarter the team finished the module.", BlockStyle { rows_made: 1, ..Default::default() });
    let rows = baselines(&s, id);
    let at = |word: &str| rows.iter().position(|r| r.1.contains(word)).unwrap_or_else(|| panic!("{word} in {rows:?}"));
    let (progress, during) = (at("Progress"), at("During"));
    let step = rows[0].0 - rows[1].0;
    let above = rows[progress - 1].0 - rows[progress].0;
    let under = rows[progress].0 - rows[during].0;
    assert!((above - 2.0 * step).abs() < 0.5, "the heading is {above} under the paragraph, rows are {step} apart: {rows:?}");
    assert!((under - step).abs() < 0.5, "the paragraph is {under} under the heading, rows are {step} apart: {rows:?}");
}

/// Text typed past the foot of the page, where nothing moves it on, is said to be cut off: how
/// many rows and letters went under the page's lower edge. Text that fits says nothing.
#[test]
fn text_pushed_under_the_foot_of_the_page_is_reported_cut_off() {
    let (mut s, id) = new_document("A short first paragraph.");
    assert_eq!(s.get(id).unwrap().cut_off(), None);
    let long: String = (0..60).map(|i| format!("Row number {i} of the long text.\n")).collect();
    typed(&mut s, id, 0, long.trim_end(), BlockStyle::default());
    let cut = s.get(id).unwrap().cut_off().expect("rows went under the foot");
    let lines = s.get(id).unwrap().text_lines(0);
    let under = lines.iter().filter(|l| (l.rect[1] + l.rect[3]) / 2.0 < 0.0).count();
    assert!(under > 0);
    assert_eq!((cut.page, cut.rows), (0, under), "{cut:?}");
    let letters: usize =
        lines.iter().filter(|l| (l.rect[1] + l.rect[3]) / 2.0 < 0.0).map(|l| l.text.chars().filter(|c| !c.is_whitespace()).count()).sum();
    assert_eq!(cut.letters, letters);
    // A letter typed in the first row (a paragraph of its own: each line was sent as one) cuts
    // off nothing more.
    typed(&mut s, id, 0, "XRow number 0 of the long text.", BlockStyle::default());
    assert_eq!(s.get(id).unwrap().cut_off(), None);
}

/// On a page that keeps its text, an edit that would push text under the page's foot is refused,
/// typed alone, in a batch or in place of the last step, and nothing changes.
#[test]
fn text_is_not_pushed_off_a_page_that_keeps_it() {
    let (mut s, id) = new_document("A short first paragraph.");
    typed(&mut s, id, 0, "A short first paragraph.\nThe last one.", BlockStyle { paragraphs: true, ..Default::default() });
    s.keep_text_on(id, vec![0]);
    let edit = |rows: usize| Edit::EditTextBlock {
        page: 0,
        block: 0,
        text: format!("A short first paragraph.{}", "\nA row.".repeat(rows)),
        style: BlockStyle { push_below: true, ..Default::default() },
    };
    let rows = |s: &Session| s.get(id).unwrap().text_lines(0).into_iter().map(|l| (l.text, l.rect)).collect::<Vec<_>>();
    s.apply(id, edit(3)).unwrap();
    let before = rows(&s);
    let refused = |r: Result<(), crate::EditError>| assert!(r.unwrap_err().to_string().contains("no room left on this page"));
    refused(s.apply(id, edit(80)));
    refused(s.apply(id, Edit::Batch { label: "Edit text".into(), edits: vec![edit(80)] }));
    refused(s.replace_last(id, edit(80)));
    let work = s.content_job(id, vec![edit(80)], true).expect("a job").run();
    assert!(s.finish_content_job(id, work).is_err());
    assert_eq!(rows(&s), before);
    // Another page's text is not looked at, nor is this one's once it need not stay.
    s.keep_text_on(id, vec![1]);
    s.apply(id, edit(80)).unwrap();
    assert!(s.get(id).unwrap().cut_off().is_some());
}

/// Every step of a key held down can be undone.
#[test]
fn hundreds_of_steps_can_be_undone() {
    let (mut s, id) = new_document("First.");
    for i in 0..250 {
        typed(&mut s, id, 0, &format!("First. {i}"), BlockStyle::default());
    }
    for _ in 0..250 {
        s.undo(id).unwrap();
    }
    assert_eq!(s.get(id).unwrap().text_blocks(0)[0].text, "First.");
}

/// On a page that keeps its text, an edit that would bring text down on the page number is refused
/// too, though the page goes on under the number; typing into the number is not.
#[test]
fn text_is_not_pushed_onto_the_page_number_of_a_page_that_keeps_it() {
    let mut s = Session::default();
    let blank = s.create_blank(A4[0], A4[1], 3).unwrap();
    let id = s.open("new.pdf", None, blank, None).unwrap();
    let write = |s: &mut Session, page: usize, foot: f64, text: &str| {
        let style = BlockStyle {
            family: Some((FontFamily::Helvetica, false, false)),
            size: Some(12.0),
            width: Some(WIDTH),
            push_below: true,
            list_item: true,
            ..Default::default()
        };
        s.apply(id, Edit::CreateTextBlock { page, rect: [MARGIN, foot, A4[0] - MARGIN, foot + 20.0], text: text.into(), style }).unwrap();
    };
    for page in 0..3 {
        write(&mut s, page, 40.0, &(page + 1).to_string());
        write(&mut s, page, 120.0, &format!("The text of page {} is here.", ["one", "two", "three"][page]));
    }
    s.keep_text_on(id, vec![0]);
    let block = |s: &Session, opens: &str| s.get(id).unwrap().text_blocks(0).iter().position(|b| b.text.starts_with(opens)).unwrap();
    let edit =
        |block: usize, text: String| Edit::EditTextBlock { page: 0, block, text, style: BlockStyle { push_below: true, ..Default::default() } };
    let body = block(&s, "The text");
    let rows = |n: usize| format!("The text of page one is here.{}", "\nA row.".repeat(n));
    s.apply(id, edit(body, rows(2))).unwrap();
    s.undo(id).unwrap();
    let refused = s.apply(id, edit(body, rows(6))).unwrap_err().to_string();
    assert!(refused.contains("no room left on this page"), "{refused}");
    let number = block(&s, "1");
    s.apply(id, edit(number, "1 of 3".into())).unwrap();
}

/// Who moves what overflows on to the next page (and says which pages keep their text) has an edit
/// refused whose text can't go on, with the reason; others have it made, and are told it is cut off.
#[test]
fn an_edit_whose_text_can_t_go_on_is_refused_and_says_why() {
    let open = |turned: bool| {
        let (mut s, id) = new_document("A short first paragraph.");
        s.apply(id, Edit::InsertBlankPage { at: 1, width: A4[0], height: A4[1] }).unwrap();
        s.apply(id, Edit::InsertBlankPage { at: 2, width: A4[0], height: A4[1] }).unwrap();
        if turned {
            s.apply(id, Edit::RotatePages { pages: vec![1], degrees: 90 }).unwrap();
        }
        (s, id)
    };
    let edit = |rows: usize, ids: bool| Edit::EditTextBlock {
        page: 0,
        block: 0,
        text: format!("A short first paragraph.{}", "\nA row.".repeat(rows)),
        style: BlockStyle { push_below: true, ids, ..Default::default() },
    };
    let (mut s, id) = open(true);
    s.keep_text_on(id, Vec::new());
    s.apply(id, edit(3, true)).unwrap();
    let before = s.get(id).unwrap().text_blocks(0)[0].text.clone();
    let said = s.apply(id, edit(80, true)).unwrap_err().to_string();
    assert!(said.contains("no room left on this page") && said.contains("because the next page is turned"), "{said}");
    assert!(s.content_job(id, vec![edit(80, true)], true).is_some_and(|job| {
        let work = job.run();
        s.finish_content_job(id, work).is_err()
    }));
    assert_eq!(s.get(id).unwrap().text_blocks(0)[0].text, before);
    s.apply(id, edit(80, false)).unwrap();

    // Nobody said that text moves on: as it always was.
    let (mut s, id) = open(true);
    s.apply(id, edit(80, true)).unwrap();
    assert!(s.get(id).unwrap().cut_off().is_some());

    // The next page takes it.
    let (mut s, id) = open(false);
    s.keep_text_on(id, Vec::new());
    s.apply(id, edit(80, true)).unwrap();
    s.apply(id, Edit::PushToNextPage { page: 0 }).unwrap();
    assert!(s.get(id).unwrap().text_lines(1).len() > 10);
}

/// Whether typed text finds its place on the next pages is seen by moving it on: that work is kept, and
/// the moves that follow take it instead of doing it once more, with the same pages coming of it.
#[test]
fn the_moves_after_an_edit_take_the_steps_the_edit_was_checked_with() {
    let typed = |checked: bool| {
        let (mut s, id) = new_document("A short first paragraph.");
        s.apply(id, Edit::InsertBlankPage { at: 1, width: A4[0], height: A4[1] }).unwrap();
        s.apply(id, Edit::InsertBlankPage { at: 2, width: A4[0], height: A4[1] }).unwrap();
        let lowest = s.get(id).unwrap().page_lowest(0).unwrap();
        if checked {
            s.keep_text_on(id, Vec::new());
        }
        let text = format!("A short first paragraph.{}", "\nA row.".repeat(80));
        s.apply(id, Edit::EditTextBlock { page: 0, block: 0, text, style: BlockStyle { push_below: true, ids: true, ..Default::default() } })
            .unwrap();
        let steps = |s: &Session| s.get(id).unwrap().editor.as_ref().unwrap().followed.len();
        let before = steps(&s);
        s.apply(id, Edit::PushToNextPageFrom { page: 0, lowest }).unwrap();
        let rows = |p: usize| s.get(id).unwrap().text_lines(p).iter().map(|l| (l.text.clone(), l.rect)).collect::<Vec<_>>();
        (before, steps(&s), rows(0), rows(1))
    };
    let (before, after, first, second) = typed(true);
    assert!(before >= 1 && after == before - 1, "{before} steps, then {after}");
    assert!(first.len() > 10 && second.len() > 10);
    assert_eq!((0, 0, first, second), typed(false));
}

/// Text that can't wrap before what stands beside it is not typed over that: the edit is refused, in words.
#[test]
fn text_is_never_typed_over_the_text_beside_it() {
    let (mut s, id) = new_document("Left");
    let left = s.get(id).unwrap().text_blocks(0)[0].rect;
    let beside = Edit::CreateTextBlock {
        page: 0,
        rect: [left[2] + 60.0, left[1], left[2] + 160.0, left[3]],
        text: "Right".into(),
        style: BlockStyle::default(),
    };
    s.apply(id, beside).unwrap();
    s.keep_text_on(id, Vec::new());
    let edit = |block: usize, text: &str| Edit::EditTextBlock {
        page: 0,
        block,
        text: text.into(),
        style: BlockStyle { push_below: true, ids: true, ..Default::default() },
    };
    let at = s.get(id).unwrap().text_blocks(0).iter().position(|b| b.text.starts_with("Left")).unwrap();
    let said = s.apply(id, edit(at, &"Left".repeat(12))).unwrap_err().to_string();
    assert!(said.contains("the text would run over the text beside it"), "{said}");
    // Words wrap before it.
    s.apply(id, edit(at, "Left and some words that have room under each other")).unwrap();
    let lines = s.get(id).unwrap().text_lines(0).to_vec();
    assert!(lines.iter().filter(|l| !l.text.contains("Right")).all(|l| l.rect[2] <= left[2] + 60.0), "{lines:?}");
}
