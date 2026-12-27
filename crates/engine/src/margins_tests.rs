//! Margins kept with a page ([`Edit::SetPageMargins`]), and where a document that is being
//! written overflows from page to page.

use crate::{BlockStyle, DocId, Edit, RangeStyle, Session};

const A4: [f64; 2] = [595.0, 842.0];

/// Paragraphs as typed into a new document: an empty line between each two.
fn typed(count: usize) -> String {
    (1..=count)
        .map(|i| format!("Paragraph {i}: the quick brown fox jumps over the lazy dog while the sun sets slowly behind the distant hills, and everybody goes home for a warm dinner with the family."))
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn new_document(margins: Option<[f64; 4]>, text: &str) -> (Session, DocId) {
    let mut s = Session::default();
    let blank = s.create_blank(A4[0], A4[1], 1).unwrap();
    let id = s.open("new.pdf", None, blank, None).unwrap();
    if let Some(margins) = margins {
        s.apply(id, Edit::SetPageMargins { pages: vec![0], margins }).unwrap();
    }
    s.apply(
        id,
        Edit::CreateTextBlock {
            page: 0,
            rect: [72.0, 72.0, A4[0] - 72.0, A4[1] - 72.0],
            text: text.into(),
            style: BlockStyle { size: Some(12.0), width: Some(A4[0] - 144.0), line_spacing: Some(1.5), ..Default::default() },
        },
    )
    .unwrap();
    (s, id)
}

fn lowest(s: &Session, id: DocId, page: usize) -> f64 {
    s.get(id).unwrap().text_blocks(page).iter().map(|b| b.rect[1]).fold(f64::INFINITY, f64::min)
}

fn all_text(s: &Session, id: DocId) -> String {
    let doc = s.get(id).unwrap();
    (0..doc.info.pages.len()).flat_map(|p| doc.text_blocks(p)).map(|b| b.reflow_text.clone()).collect::<Vec<_>>().join(" ")
}

/// Moves what overflows on until nothing does, as the program does after typing.
fn settle(s: &mut Session, id: DocId) {
    let mut page = 0;
    while page < s.get(id).unwrap().info.pages.len() {
        if s.get(id).unwrap().page_overflows(page) {
            s.apply(id, Edit::PushToNextPageAuto { page }).unwrap_or_else(|e| panic!("page {} says it overflows, but: {e}", page + 1));
        }
        page += 1;
    }
}

#[test]
fn a_new_document_fills_pages_down_to_its_margin_and_goes_on() {
    let margins = [72.0, 72.0, 72.0, 72.0];
    let (mut s, id) = new_document(Some(margins), &typed(30));
    settle(&mut s, id);
    let pages = s.get(id).unwrap().info.pages.len();
    assert!(pages >= 3, "{pages} pages");
    for page in 0..pages {
        assert!(lowest(&s, id, page) >= 71.5, "page {} goes down to {}", page + 1, lowest(&s, id, page));
        let kept = s.get(id).unwrap().page_margins(page);
        assert_eq!(kept, Some(margins), "page {} has the margins", page + 1);
    }
    // Full pages are full: less than a paragraph and its empty line is left over.
    assert!(lowest(&s, id, 0) < 72.0 + 60.0, "{}", lowest(&s, id, 0));
    let text = all_text(&s, id);
    let places: Vec<usize> = (1..=30).map(|i| text.find(&format!("Paragraph {i}:")).unwrap_or_else(|| panic!("paragraph {i} is gone"))).collect();
    assert!(places.is_sorted(), "{places:?}");
}

/// Line ends typed before the first letter: with more of them than the page has rows, the letters
/// go on to the next page, whole, however few they are. They stayed under the foot of the page.
#[test]
fn text_typed_after_a_page_of_line_ends_is_on_the_next_page() {
    for (rows, page) in [(0, 0), (3, 0), (30, 0), (45, 1), (70, 1), (200, 1)] {
        for text in ["Word", "Word and\nanother\nand another"] {
            let (mut s, id) = new_document(Some([72.0; 4]), &format!("{}{text}", "\n".repeat(rows)));
            settle(&mut s, id);
            let doc = s.get(id).unwrap();
            assert_eq!(doc.info.pages.len(), page + 1, "{rows} line ends, {text:?}");
            let words: Vec<&str> = text.split_whitespace().collect();
            let on_page = doc.text_blocks(page).iter().map(|b| b.reflow_text.clone()).collect::<Vec<_>>().join(" ");
            assert_eq!(on_page.split_whitespace().collect::<Vec<_>>(), words, "{rows} line ends");
            assert!(doc.text_blocks(page).iter().all(|b| b.rect[1] >= 71.5 && b.rect[3] <= A4[1] - 70.0), "{rows} line ends, {text:?}");
        }
    }
}

#[test]
fn every_length_of_text_settles_with_or_without_margins() {
    for margins in [Some([72.0; 4]), None] {
        for count in 10..=18 {
            for end in ["", "\n\n"] {
                let (mut s, id) = new_document(margins, &format!("{}{end}", typed(count)));
                settle(&mut s, id);
                let text = all_text(&s, id);
                for i in 1..=count {
                    assert!(text.contains(&format!("Paragraph {i}:")), "{margins:?}, {count} paragraphs: {i} is gone");
                }
            }
        }
    }
}

#[test]
fn a_last_page_with_little_on_it_does_not_tell_where_pages_end() {
    for margins in [Some([72.0; 4]), None] {
        let (mut s, id) = new_document(margins, &typed(15));
        settle(&mut s, id);
        assert_eq!(s.get(id).unwrap().info.pages.len(), 2, "{margins:?}");
        assert!(lowest(&s, id, 1) > 400.0, "the last page is mostly empty");
        assert!(!s.get(id).unwrap().page_overflows(0), "{margins:?}: the first page is no fuller than it may be");
    }
}

#[test]
fn text_comes_back_down_to_the_margin_after_a_deletion() {
    let (mut s, id) = new_document(Some([72.0; 4]), &typed(22));
    settle(&mut s, id);
    let before = s.get(id).unwrap().text_blocks(1).len();
    let style = BlockStyle { push_below: true, ..Default::default() };
    for _ in 0..4 {
        s.apply(id, Edit::EditTextBlock { page: 0, block: 2, text: String::new(), style: style.clone() }).unwrap();
    }
    s.apply(id, Edit::PullFromNextPage { page: 0 }).unwrap();
    let left = s.get(id).unwrap().text_blocks(1).len();
    assert!(left > 0 && left < before, "{before} paragraphs on the second page, then {left}");
    assert!(lowest(&s, id, 0) >= 71.5 && lowest(&s, id, 0) < 72.0 + 60.0, "{}", lowest(&s, id, 0));
}

/// Text that starts far down its page, under a picture for instance, goes on at the top margin of
/// the next page, not as far down as it started. Both when the first paragraph is split and when
/// a later one moves.
#[test]
fn text_that_starts_low_goes_on_at_the_top_margin() {
    let top_of = |text: &str, rect: [f64; 4]| {
        let mut s = Session::default();
        let blank = s.create_blank(A4[0], A4[1], 1).unwrap();
        let id = s.open("new.pdf", None, blank, None).unwrap();
        s.apply(id, Edit::SetPageMargins { pages: vec![0], margins: [72.0; 4] }).unwrap();
        let style = BlockStyle { size: Some(12.0), width: Some(A4[0] - 144.0), ..Default::default() };
        s.apply(id, Edit::CreateTextBlock { page: 0, rect, text: text.into(), style }).unwrap();
        settle(&mut s, id);
        assert!(s.get(id).unwrap().info.pages.len() > 1);
        s.get(id).unwrap().text_blocks(1).iter().map(|b| b.rect[3]).fold(0.0, f64::max)
    };
    let high = [72.0, 72.0, A4[0] - 72.0, A4[1] - 72.0];
    let low = [72.0, 72.0, A4[0] - 72.0, 300.0];
    let one = "The quick brown fox jumps over the lazy dog while the sun sets slowly. ".repeat(90);
    for text in [typed(30), one] {
        let (usual, under) = (top_of(&text, high), top_of(&text, low));
        assert!(usual <= A4[1] - 70.0 && usual > A4[1] - 90.0, "the second page starts at {usual}");
        assert!((usual - under).abs() < 3.0, "the second page starts at {under}, not at {usual}");
    }
}

#[test]
fn margins_survive_saving_and_go_to_blank_pages_of_the_same_size() {
    let margins = [50.0, 60.0, 70.0, 80.0];
    let (mut s, id) = new_document(Some(margins), "One line.");
    s.apply(id, Edit::InsertBlankPage { at: 1, width: A4[0], height: A4[1] }).unwrap();
    s.apply(id, Edit::InsertBlankPage { at: 2, width: 300.0, height: 300.0 }).unwrap();
    let bytes = s.save_bytes(id).unwrap();
    s.check_save(id, &bytes).unwrap();
    let mut s = Session::default();
    let id = s.open("again.pdf", None, bytes, None).unwrap();
    let doc = s.get(id).unwrap();
    assert_eq!([doc.page_margins(0), doc.page_margins(1), doc.page_margins(2)], [Some(margins), Some(margins), None]);
    // Margins that leave no room are refused, and nothing changes.
    assert!(s.apply(id, Edit::SetPageMargins { pages: vec![0, 1], margins: [0.0, 300.0, 0.0, 300.0] }).is_err());
    assert_eq!(s.get(id).unwrap().page_margins(0), Some(margins));
}

/// What is typed on into a line that stands alone: it keeps to the margin, its rows as far apart
/// as a new text's, in both ways the paragraph may be written (with and without a style of its own
/// for some of the words).
#[test]
fn a_line_typed_on_into_a_paragraph_keeps_the_margin_and_the_line_spacing() {
    let long = typed(1);
    let word = RangeStyle { range: 0..9, bold: Some(true), ..Default::default() };
    for ranges in [vec![], vec![word]] {
        let (mut s, id) = new_document(Some([72.0; 4]), "Paragraph 1");
        s.apply(id, Edit::EditTextBlock { page: 0, block: 0, text: long.clone(), style: BlockStyle { ranges, ..Default::default() } }).unwrap();
        let doc = s.get(id).unwrap();
        let blocks = doc.text_blocks(0);
        assert_eq!(blocks.len(), 1);
        assert!(blocks[0].rect[2] <= A4[0] - 72.0 + 0.5, "right edge {}", blocks[0].rect[2]);
        let mut rows: Vec<f64> = doc.text_lines(0).iter().map(|l| l.baseline()[1]).collect();
        rows.dedup_by(|a, b| (*a - *b).abs() < 0.1);
        assert!(rows.len() > 1);
        for pair in rows.windows(2) {
            assert!((pair[0] - pair[1] - 14.4).abs() < 0.1, "rows {} apart", pair[0] - pair[1]);
        }
    }
}

/// Lines typed as paragraphs are each a paragraph once written, in both ways a paragraph may be
/// written, and one can be centred without the others moving.
#[test]
fn lines_typed_as_paragraphs_are_paragraphs_of_their_own() {
    let body = "The quick brown fox jumps over the lazy dog while the sun sets slowly behind the distant hills, and everybody goes home.";
    let text = format!("A title\n{body}\n\nThe end");
    let word = RangeStyle { range: 2..7, bold: Some(true), ..Default::default() };
    for ranges in [vec![], vec![word]] {
        let style = BlockStyle { paragraphs: true, push_below: true, ranges, ..Default::default() };
        let (mut s, id) = new_document(Some([72.0; 4]), "A");
        s.apply(id, Edit::EditTextBlock { page: 0, block: 0, text: text.clone(), style }).unwrap();
        let read =
            |s: &Session| -> Vec<(String, [f64; 4])> { s.get(id).unwrap().text_blocks(0).iter().map(|b| (b.reflow_text.clone(), b.rect)).collect() };
        let before = read(&s);
        // The empty row typed between the paragraphs is read back as the end of the one above it.
        assert_eq!(before.iter().map(|b| b.0.as_str()).collect::<Vec<_>>(), ["A title", format!("{body}\n").as_str(), "The end"]);
        let centred = BlockStyle { align: Some(crate::TextAlign::Center), push_below: true, ..Default::default() };
        s.apply(id, Edit::EditTextBlock { page: 0, block: 0, text: "A title".into(), style: centred }).unwrap();
        let after = read(&s);
        assert_eq!(after.len(), 3);
        let middle = (after[0].1[0] + after[0].1[2]) / 2.0;
        assert!((middle - A4[0] / 2.0).abs() < 1.0, "the title's middle is at {middle}");
        for (b, a) in before.iter().zip(&after).skip(1) {
            assert!(b.0 == a.0 && b.1.iter().zip(&a.1).all(|(b, a)| (b - a).abs() < 0.01), "{b:?} became {a:?}");
        }
    }
}

#[test]
fn text_carried_between_pages_keeps_the_distance_between_its_paragraphs() {
    let body = "The quick brown fox jumps over the lazy dog while the sun sets slowly behind the distant hills, and everybody goes home.";
    for count in [30, 25] {
        // With 25, one paragraph alone is on page 2.
        carries_evenly(body, count);
    }
}

fn carries_evenly(body: &str, count: usize) {
    let text: Vec<String> = (1..=count).map(|i| format!("{i} {body}")).collect();
    let style = || BlockStyle { paragraphs: true, push_below: true, ..Default::default() };
    let (mut s, id) = new_document(Some([72.0; 4]), "A");
    s.apply(id, Edit::EditTextBlock { page: 0, block: 0, text: text.join("\n"), style: style() }).unwrap();
    settle(&mut s, id);
    // The rows' distances on both pages, from the top down.
    let steps = |s: &Session| -> Vec<f64> {
        let cos = &s.get(id).unwrap().editor.as_ref().unwrap().cos;
        let mut out = Vec::new();
        for page in 0..2 {
            let mut at: Vec<f64> = pdfcraft_edit::text_lines(cos, page).unwrap().iter().map(|l| l.baseline()[1]).collect();
            at.sort_by(|a, b| b.total_cmp(a));
            at.dedup_by(|a, b| (*a - *b).abs() < 1.0);
            out.extend(at.windows(2).map(|w| w[0] - w[1]));
        }
        out
    };
    let usual = steps(&s)[0];
    let even = |s: &Session, what: &str| {
        let odd: Vec<f64> = steps(s).into_iter().filter(|d| (d - usual).abs() > 0.1).collect();
        assert!(odd.is_empty(), "{what}: rows are {usual} apart, but some {odd:?}");
    };
    even(&s, "typed at once");
    // Grown on page 1, some goes on to page 2, above what is there.
    if count > 25 {
        let grown = format!("{0} {body} {body} {body}", text[0]);
        s.apply(id, Edit::EditTextBlock { page: 0, block: 0, text: grown, style: style() }).unwrap();
        settle(&mut s, id);
        even(&s, "pushed on");
    } else {
        assert_eq!(s.get(id).unwrap().text_blocks(1).len(), 1);
    }
    for block in 0..3 {
        s.apply(id, Edit::EditTextBlock { page: 0, block, text: "Short".into(), style: style() }).unwrap();
    }
    let there = s.get(id).unwrap().text_blocks(1).len();
    s.apply(id, Edit::PullFromNextPage { page: 0 }).unwrap();
    assert!(s.get(id).unwrap().text_blocks(1).len() < there, "something came back");
    even(&s, "pulled back");
}

#[test]
fn text_carried_to_the_next_page_flows_around_a_picture_there() {
    let body = "The quick brown fox jumps over the lazy dog while the sun sets slowly behind the distant hills, and everybody goes home.";
    let text: Vec<String> = (1..=40).map(|i| format!("{i} {body}")).collect();
    let style = BlockStyle { paragraphs: true, push_below: true, ..Default::default() };
    let (mut s, id) = new_document(Some([72.0; 4]), "A");
    s.apply(id, Edit::EditTextBlock { page: 0, block: 0, text: text.join("\n"), style }).unwrap();
    settle(&mut s, id);
    let mut png = Vec::new();
    let mut enc = png::Encoder::new(&mut png, 20, 10);
    enc.set_color(png::ColorType::Rgb);
    enc.write_header().unwrap().write_image_data(&[90; 600]).unwrap();
    let rect = [200.0, 600.0, 400.0, 700.0];
    s.apply(id, Edit::AddImage { page: 1, rect: Some(rect), name: "p.png".into(), bytes: std::sync::Arc::new(png) }).unwrap();
    s.apply(id, Edit::WrapText { page: 1, base: None, around: Vec::new(), beside: vec![0], leave: false }).unwrap();
    let cos = &s.get(id).unwrap().editor.as_ref().unwrap().cos;
    for l in pdfcraft_edit::text_lines(cos, 1).unwrap() {
        let r = l.rect;
        assert!(r[0] >= rect[2] || r[2] <= rect[0] || r[1] >= rect[3] || r[3] <= rect[1], "under the picture: {:?}", l.text);
    }
}

/// Saves as the program does: the file just written is what the next save adds to.
fn save(s: &mut Session, id: DocId) -> pdfcraft_cos::Document {
    let bytes = s.save_bytes(id).unwrap();
    s.mark_saved(id, bytes.clone(), None).unwrap();
    pdfcraft_cos::Document::open(bytes).unwrap()
}

/// PDFium passes over an object whose generation is lower than one an earlier revision of the
/// file gave for its number: the object is lost there, and the page drawn empty.
fn none_lost(before: &pdfcraft_cos::Document, after: &pdfcraft_cos::Document) {
    let old = before.object_numbers();
    let back: Vec<u32> = after.object_numbers().into_iter().filter(|n| old.binary_search(n).is_err()).collect();
    assert!(!back.is_empty(), "something came back");
    for n in back {
        assert!(after.generation(n) >= before.generation(n), "object {n}");
    }
}

#[test]
fn text_undone_saved_and_redone_is_kept_in_the_file() {
    let (mut s, id) = new_document(Some([72.0; 4]), "Text");
    save(&mut s, id);
    let body = "More text, in a paragraph of its own.";
    s.apply(id, Edit::EditTextBlock { page: 0, block: 0, text: body.into(), style: BlockStyle::default() }).unwrap();
    s.apply(id, Edit::InsertBlankPage { at: 1, width: A4[0], height: A4[1] }).unwrap();
    save(&mut s, id);
    s.undo(id).unwrap();
    s.undo(id).unwrap();
    let undone = save(&mut s, id);
    s.redo(id).unwrap();
    s.redo(id).unwrap();
    none_lost(&undone, &save(&mut s, id));
}

#[test]
fn a_page_deleted_saved_and_brought_back_is_kept_in_the_file() {
    let (mut s, id) = new_document(Some([72.0; 4]), "Text");
    s.apply(id, Edit::InsertBlankPage { at: 1, width: A4[0], height: A4[1] }).unwrap();
    save(&mut s, id);
    s.apply(id, Edit::DeletePages { pages: vec![0] }).unwrap();
    let deleted = save(&mut s, id);
    s.undo(id).unwrap();
    none_lost(&deleted, &save(&mut s, id));
}
