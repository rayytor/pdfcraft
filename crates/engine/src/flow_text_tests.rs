//! Text flowing around an added picture (Dokuman's Wrap Text Around, `Edit::WrapText` with
//! `beside`): rows beside the picture are shortened or split around it, a margin away, the
//! paragraphs are rewrapped and keep their words in order, what is below moves down, and putting
//! the picture in front again gives back the page exactly.

use std::sync::Arc;

use crate::{AddedContent, BlockStyle, DocId, Edit, Session};

/// The column the test paragraphs are set in, and their size and leading.
const LEFT: f64 = 72.0;
const RIGHT: f64 = 528.0;
const SIZE: f64 = 10.0;
const LEAD: f64 = 12.0;
/// The margin a 10 pt text keeps from a picture.
const MARGIN: f64 = 5.0;

const WORDS: &str = "the quick brown fox jumps over a lazy dog while seven bright yellow birds sing about the long \
     summer days and quiet nights spent near the river where old boats rest under tall green trees and \
     children play with paper kites until the evening light fades into a deep blue sky full of stars";

/// `n` words of [`WORDS`] (over and over), starting at word `from`.
fn words(from: usize, n: usize) -> Vec<&'static str> {
    let all: Vec<&str> = WORDS.split_whitespace().collect();
    (0..n).map(|i| all[(from + i) % all.len()]).collect()
}

/// A justified paragraph of `words` from `top` down in the column, its first row indented
/// `indent`: each row but the last stretched to the right edge with word spacing.
fn paragraph(words: &[&str], top: f64, indent: f64) -> (String, f64) {
    let width = |s: &str| pdfcraft_fonts::helvetica_width(s, SIZE);
    let mut rows: Vec<Vec<&str>> = vec![Vec::new()];
    for w in words {
        let room = RIGHT - LEFT - if rows.len() == 1 { indent } else { 0.0 };
        let row = rows.last_mut().unwrap();
        let mut tried = row.clone();
        tried.push(w);
        if !row.is_empty() && width(&tried.join(" ")) > room {
            rows.push(vec![w]);
        } else {
            *row = tried;
        }
    }
    let mut s = String::from("BT /F1 10 Tf");
    let count = rows.len();
    for (i, row) in rows.iter().enumerate() {
        let x = LEFT + if i == 0 { indent } else { 0.0 };
        let text = row.join(" ");
        let gaps = row.len().saturating_sub(1).max(1) as f64;
        let tw = if i + 1 < count { (RIGHT - x - width(&text)) / gaps } else { 0.0 };
        s.push_str(&format!(" {tw:.4} Tw 1 0 0 1 {x} {} Tm ({text}) Tj", top - LEAD * i as f64));
    }
    s.push_str(" 0 Tw ET\n");
    (s, top - LEAD * count as f64)
}

/// A one-page document of three justified paragraphs, a blank row between them, and a page
/// number at the foot.
fn document(content: &str) -> Vec<u8> {
    file(vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_owned(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_owned(),
    ])
}

/// The PDF file of the objects `objs`, numbered from 1; the first is the catalog.
fn file(objs: Vec<String>) -> Vec<u8> {
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        bytes.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    bytes
}

/// Three paragraphs of 60, 50 and 40 words from 700 down.
fn three_paragraphs() -> String {
    three_indented(18.0)
}

/// [`three_paragraphs`] with their first rows indented `indent`.
fn three_indented(indent: f64) -> String {
    let (a, end) = paragraph(&words(0, 60), 700.0, indent);
    let (b, end) = paragraph(&words(60, 50), end - LEAD, indent);
    let (c, _) = paragraph(&words(110, 40), end - LEAD, indent);
    format!("{a}{b}{c}")
}

fn png() -> Arc<Vec<u8>> {
    let mut png = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png, 20, 10);
        enc.set_color(png::ColorType::Rgb);
        enc.write_header().unwrap().write_image_data(&[90; 600]).unwrap();
    }
    Arc::new(png)
}

/// A page's text lines: each one's text and box.
type Lines = Vec<(String, [f64; 4])>;

struct Page {
    s: Session,
    id: DocId,
}

impl Page {
    fn open(content: &str) -> Self {
        let mut s = Session::new();
        let id = s.open("flow.pdf", None, Arc::new(document(content)), None).unwrap();
        Self { s, id }
    }

    /// The page's text lines (text, box).
    fn lines(&self) -> Lines {
        let cos = &self.s.get(self.id).unwrap().editor.as_ref().unwrap().cos;
        pdfcraft_edit::text_lines(cos, 0)
            .unwrap()
            .into_iter()
            .filter(|l| !l.text.trim().is_empty())
            .map(|l| (l.text.trim().to_owned(), l.rect))
            .collect()
    }

    /// Every word on the page, in the order its paragraphs read.
    fn words(&self) -> Vec<String> {
        self.s.get(self.id).unwrap().text_blocks(0).iter().flat_map(|b| b.text.split_whitespace().map(str::to_owned).collect::<Vec<_>>()).collect()
    }

    /// Adds the picture at `rect` (it is drawn there: the test picture is 2 : 1, as `rect` must be).
    fn add_picture(&mut self, rect: [f64; 4]) -> usize {
        self.s.apply(self.id, Edit::AddImage { page: 0, rect: Some(rect), name: "p.png".into(), bytes: png() }).unwrap();
        self.s.get(self.id).unwrap().added().len() - 1
    }

    fn base(&self) -> pdfcraft_edit::text::PageLayout {
        self.s.get(self.id).unwrap().page_layout(0).unwrap()
    }
}

fn wrap(base: &pdfcraft_edit::text::PageLayout, below: Vec<usize>, beside: Vec<usize>) -> Edit {
    Edit::WrapText { page: 0, base: Some(base.clone()), around: below, beside, leave: false }
}

/// The lines whose box comes within `margin` of `rect`.
fn near(lines: &[(String, [f64; 4])], rect: [f64; 4], margin: f64) -> Vec<String> {
    let r = [rect[0] - margin, rect[1] - margin, rect[2] + margin, rect[3] + margin];
    lines.iter().filter(|(_, l)| l[0] < r[2] && l[2] > r[0] && l[1] < r[3] && l[3] > r[1]).map(|(t, _)| t.clone()).collect()
}

/// The lines whose height overlaps the picture's (beside it, or across it).
fn beside(lines: &[(String, [f64; 4])], rect: [f64; 4]) -> Vec<[f64; 4]> {
    lines.iter().filter(|(_, l)| l[1] < rect[3] && l[3] > rect[1]).map(|(_, l)| *l).collect()
}

/// Wrapped around a picture in `rect`: no line comes within the margin of it (a hair less, for
/// the letters' boxes), the words read as before, and the lines above it are where they were.
fn wraps_cleanly(page: &mut Page, rect: [f64; 4]) -> (Lines, Lines) {
    let before = page.lines();
    let words = page.words();
    let base = page.base();
    let index = page.add_picture(rect);
    page.s.apply(page.id, wrap(&base, Vec::new(), vec![index])).unwrap();
    let after = page.lines();
    assert!(near(&after, rect, MARGIN - 0.5).is_empty(), "text by the picture: {:?}", near(&after, rect, MARGIN - 0.5));
    assert_eq!(page.words(), words, "the words read as before");
    for (text, r) in before.iter().filter(|(_, r)| r[1] > rect[3] + MARGIN + 1.0) {
        assert!(after.iter().any(|(t, a)| t == text && a.iter().zip(r).all(|(x, y)| (x - y).abs() < 0.01)), "{text:?} above the picture moved");
    }
    (before, after)
}

#[test]
fn rows_beside_a_picture_at_the_right_end_before_it_and_stay_justified() {
    let mut page = Page::open(&three_paragraphs());
    let rect = [380.0, 600.0, 540.0, 680.0];
    let (_, after) = wraps_cleanly(&mut page, rect);
    let rows = beside(&after, rect);
    assert!(rows.len() >= 6, "rows beside the picture: {rows:?}");
    // Each is stretched to the room it has, the last of a paragraph aside.
    let ending = rows.iter().filter(|r| (r[2] - (rect[0] - MARGIN)).abs() < 1.0).count();
    assert!(ending + 2 >= rows.len(), "rows end at the picture's margin: {rows:?}");
    assert!(rows.iter().all(|r| r[0] < LEFT + 20.0 && r[2] <= rect[0] - MARGIN + 0.5));
}

#[test]
fn rows_beside_a_picture_at_the_left_start_after_it() {
    let mut page = Page::open(&three_paragraphs());
    let rect = [60.0, 600.0, 220.0, 680.0];
    let (_, after) = wraps_cleanly(&mut page, rect);
    let rows = beside(&after, rect);
    assert!(rows.len() >= 6);
    assert!(rows.iter().all(|r| r[0] >= rect[2] + MARGIN - 0.5 && r[0] <= rect[2] + MARGIN + 0.5), "{rows:?}");
    // Below the picture the rows have the whole width again.
    let lower: Vec<_> = after.iter().filter(|(_, r)| r[3] < rect[1] - MARGIN - LEAD).map(|(_, r)| r).collect();
    assert!(lower.iter().filter(|r| r[0] < LEFT + 0.5).count() >= 2, "{after:?}");
}

#[test]
fn a_picture_in_the_middle_has_text_on_both_sides_read_left_then_right() {
    let mut page = Page::open(&three_paragraphs());
    let rect = [250.0, 610.0, 350.0, 660.0];
    let (_, after) = wraps_cleanly(&mut page, rect);
    let rows = beside(&after, rect);
    let left: Vec<_> = rows.iter().filter(|r| r[2] <= rect[0]).collect();
    let right: Vec<_> = rows.iter().filter(|r| r[0] >= rect[2]).collect();
    assert!(left.len() >= 4 && left.len() == right.len(), "{rows:?}");
    // In the text, each line's left part comes before its right part.
    let lines = page.lines();
    let at = |r: &[f64; 4]| lines.iter().position(|(_, l)| l == r).unwrap();
    for l in &left {
        let r = right.iter().find(|r| (r[1] - l[1]).abs() < 0.5).expect("a right part on the same line");
        assert!(at(l) < at(r));
    }
}

#[test]
fn a_picture_leaving_too_little_room_beside_it_sends_the_rows_below() {
    let mut page = Page::open(&three_paragraphs());
    // 20 pt from the left edge: no room for words there, and the right side has it.
    let rect = [92.0, 610.0, 512.0, 640.0];
    let (_, after) = wraps_cleanly(&mut page, rect);
    assert!(beside(&after, [rect[0] - MARGIN, rect[1] - MARGIN, rect[2] + MARGIN, rect[3] + MARGIN]).is_empty(), "no row beside it");
}

#[test]
fn a_full_width_picture_moves_the_rows_it_reaches_below_it() {
    let mut page = Page::open(&three_paragraphs());
    let rect = [60.0, 620.0, 540.0, 680.0];
    let (before, after) = wraps_cleanly(&mut page, rect);
    assert!(beside(&after, rect).is_empty());
    // The page's lowest line moved down by the rows the picture took.
    let low = |l: &[(String, [f64; 4])]| l.iter().map(|(_, r)| r[1]).fold(f64::INFINITY, f64::min);
    assert!(low(&after) < low(&before) - LEAD * 4.0);
}

#[test]
fn a_picture_across_two_paragraphs_has_both_flow_beside_it() {
    let mut page = Page::open(&three_paragraphs());
    let blocks = page.s.get(page.id).unwrap().text_blocks(0);
    let gap = blocks[0].rect[1];
    let rect = [380.0, gap - 40.0, 540.0, gap + 40.0];
    let (_, after) = wraps_cleanly(&mut page, rect);
    let rows = beside(&after, rect);
    assert!(rows.iter().all(|r| r[2] <= rect[0] - MARGIN + 0.5));
    let blocks = page.s.get(page.id).unwrap().text_blocks(0);
    let flowed = blocks.iter().filter(|b| b.rect[1] < rect[3] && b.rect[3] > rect[1]).count();
    assert!(flowed >= 2, "both paragraphs are beside it: {flowed}");
}

#[test]
fn no_room_on_the_page_refuses_and_leaves_it_as_it_was() {
    // A page full to its foot.
    let (a, _) = (300..2000).step_by(10).map(|n| paragraph(&words(0, n), 760.0, 0.0)).find(|(_, end)| *end < 40.0).unwrap();
    let mut page = Page::open(&a);
    let base = page.base();
    let index = page.add_picture([60.0, 400.0, 540.0, 640.0]);
    let before = page.lines();
    let err = page.s.apply(page.id, wrap(&base, Vec::new(), vec![index])).unwrap_err().to_string();
    assert!(err.contains("no room"), "{err}");
    assert_eq!(page.lines(), before);
}

#[test]
fn moving_switching_and_undoing_give_back_each_layout_exactly() {
    let mut page = Page::open(&three_paragraphs());
    let original = page.lines();
    let base = page.base();
    let rect = [380.0, 600.0, 540.0, 680.0];
    let index = page.add_picture(rect);
    page.s.apply(page.id, wrap(&base, Vec::new(), vec![index])).unwrap();
    let flowed = page.lines();
    assert_ne!(flowed, original);
    // Moved: the text goes back and flows around the picture where it is now, in one step.
    let lower = [60.0, 500.0, 220.0, 580.0];
    let AddedContent::Image(mut image) = page.s.get(page.id).unwrap().added()[index].content.clone() else { panic!("an image") };
    image.rect = lower;
    let moved_edit = Edit::Batch {
        label: "Move picture".into(),
        edits: vec![Edit::UpdateContent { page: 0, index, content: AddedContent::Image(image) }, wrap(&base, Vec::new(), vec![index])],
    };
    page.s.apply(page.id, moved_edit).unwrap();
    let moved = page.lines();
    assert!(near(&moved, lower, MARGIN - 0.5).is_empty());
    for (text, r) in original.iter().filter(|(_, r)| r[1] > lower[3] + MARGIN + 1.0) {
        assert!(moved.iter().any(|(t, a)| t == text && a == r), "{text:?} above the new place is back where it was");
    }
    // Move Text Below, then Bring to Front (the page exactly as it was), then Wrap Text Around.
    page.s.apply(page.id, wrap(&base, vec![index], Vec::new())).unwrap();
    let below = page.lines();
    assert!(near(&below, lower, 0.5).is_empty());
    page.s.apply(page.id, wrap(&base, Vec::new(), Vec::new())).unwrap();
    assert_eq!(page.lines(), original, "in front, the text is exactly as it was");
    page.s.apply(page.id, wrap(&base, Vec::new(), vec![index])).unwrap();
    assert_eq!(page.lines(), moved, "wrapped around it again, exactly as before");
    for expected in [&original, &below, &moved, &flowed] {
        page.s.undo(page.id).unwrap();
        assert_eq!(&page.lines(), expected);
    }
    page.s.redo(page.id).unwrap();
    assert_eq!(page.lines(), moved);
}

#[test]
fn typing_in_a_paragraph_beside_the_picture_keeps_it_clear_of_the_picture() {
    let mut page = Page::open(&three_paragraphs());
    let rect = [250.0, 610.0, 350.0, 660.0];
    wraps_cleanly(&mut page, rect);
    let blocks = page.s.get(page.id).unwrap().text_blocks(0);
    let (n, block) = blocks.iter().enumerate().find(|(_, b)| b.rect[1] < rect[3] && b.rect[3] > rect[1]).unwrap();
    let text = block.reflow_text.replacen("quick", "quick and rather slow", 1);
    // The page's words with the typed ones after the paragraph's first "quick".
    let mut words: Vec<String> = Vec::new();
    for (i, b) in blocks.iter().enumerate() {
        let own: Vec<String> = b.text.split_whitespace().map(str::to_owned).collect();
        let at = own.iter().position(|w| w == "quick").filter(|_| i == n);
        for (k, w) in own.into_iter().enumerate() {
            words.push(w);
            if Some(k) == at {
                words.extend(["and", "rather", "slow"].map(str::to_owned));
            }
        }
    }
    let style = BlockStyle { push_below: true, flow_around: vec![0], ..Default::default() };
    let typed = Edit::Batch {
        label: "Edit text".into(),
        edits: vec![
            Edit::EditTextBlock { page: 0, block: n, text, style },
            Edit::WrapText { page: 0, base: None, around: Vec::new(), beside: vec![0], leave: false },
        ],
    };
    page.s.apply(page.id, typed).unwrap();
    let after = page.lines();
    assert!(near(&after, rect, MARGIN - 0.5).is_empty(), "{:?}", near(&after, rect, MARGIN - 0.5));
    assert_eq!(page.words(), words);
    // Still split around the picture.
    let rows = beside(&after, rect);
    assert!(rows.iter().any(|r| r[2] <= rect[0]) && rows.iter().any(|r| r[0] >= rect[2]));
}

/// `n` in the page's paragraph that holds `find` (the first such) becomes `with`, as typed: beside
/// the added pictures `beside` when there are any.
fn type_over(page: &mut Page, find: &str, with: &str, beside: Vec<usize>) {
    let blocks = page.s.get(page.id).unwrap().text_blocks(0);
    let (block, b) = blocks.iter().enumerate().find(|(_, b)| b.reflow_text.contains(find)).unwrap();
    let text = b.reflow_text.replacen(find, with, 1);
    let style = BlockStyle { push_below: true, flow_around: beside.clone(), ..Default::default() };
    let mut edits = vec![Edit::EditTextBlock { page: 0, block, text, style }];
    if !beside.is_empty() {
        edits.push(Edit::WrapText { page: 0, base: None, around: Vec::new(), beside, leave: false });
    }
    page.s.apply(page.id, Edit::Batch { label: "Edit text".into(), edits }).unwrap();
}

/// The page's rows of text, one under the other: their words, where they start and how high.
fn rows(page: &Page) -> Vec<(String, f64, f64)> {
    let mut out: Vec<(String, f64, f64)> = Vec::new();
    for (text, r) in page.lines() {
        match out.last_mut() {
            Some(row) if (row.2 - r[1]).abs() < 1.0 => row.0.push_str(&format!(" {text}")),
            _ => out.push((text, r[0], r[1])),
        }
    }
    out.into_iter().map(|(t, x, y)| (t.split_whitespace().collect::<Vec<_>>().join(" "), x, y)).collect()
}

fn same_rows(a: &[(String, f64, f64)], b: &[(String, f64, f64)]) {
    for (n, (a, b)) in a.iter().zip(b).enumerate() {
        assert!(a.0 == b.0 && (a.1 - b.1).abs() < 1.0 && (a.2 - b.2).abs() < 1.0, "row {n}\n{a:?}\n{b:?}");
    }
    assert_eq!(a.len(), b.len());
}

/// `content` with its rows not stretched to the right edge, as text typed in Dokuman is.
fn ragged(content: &str) -> String {
    let parts: Vec<&str> = content.split(' ').collect();
    let stretched = |i: usize| parts.get(i + 1) == Some(&"Tw");
    (0..parts.len()).map(|i| if stretched(i) { "0" } else { parts[i] }).collect::<Vec<_>>().join(" ")
}

const MORE: &str = "quick and rather slow and by no means small or timid but still somewhat careful and thoughtful";

#[test]
fn typed_into_beside_a_picture_the_text_is_without_it_as_if_it_never_stood_there() {
    // At the right, in the middle, too wide for text beside it, and at the left, over where the
    // rows start (an indent the picture stood on is not kept).
    let places = [
        ([380.0, 600.0, 540.0, 680.0], 18.0),
        ([250.0, 610.0, 350.0, 660.0], 18.0),
        ([80.0, 600.0, 520.0, 680.0], 18.0),
        ([60.0, 600.0, 220.0, 680.0], 0.0),
        // Between two paragraphs: the second went on below it.
        ([80.0, 565.0, 520.0, 655.0], 18.0),
    ];
    for (rect, indent) in places {
        // A page made in Dokuman: left aligned between the margins it says it has.
        let open = || {
            let mut page = Page::open(&ragged(&three_indented(indent)));
            page.s.apply(page.id, Edit::SetPageMargins { pages: vec![0], margins: [72.0, 600.0 - RIGHT, 72.0, LEFT] }).unwrap();
            page
        };
        let mut plain = open();
        type_over(&mut plain, "quick", MORE, Vec::new());
        let mut page = open();
        let base = page.base();
        let index = page.add_picture(rect);
        page.s.apply(page.id, wrap(&base, Vec::new(), vec![index])).unwrap();
        type_over(&mut page, "quick", MORE, vec![index]);
        assert!(near(&page.lines(), rect, MARGIN - 0.5).is_empty());
        page.s.apply(page.id, Edit::StraightenText { page: 0, pictures: vec![index] }).unwrap();
        same_rows(&rows(&page), &rows(&plain));
    }
}

#[test]
fn text_typed_shorter_above_a_picture_comes_back_up_to_it() {
    let rect = [80.0, 560.0, 520.0, 640.0];
    let mut page = Page::open(&three_paragraphs());
    let original = rows(&page);
    type_over(&mut page, "quick", MORE, Vec::new());
    let base = page.base();
    let index = page.add_picture(rect);
    page.s.apply(page.id, wrap(&base, Vec::new(), vec![index])).unwrap();
    type_over(&mut page, MORE, "quick", vec![index]);
    let after = page.lines();
    assert!(near(&after, rect, MARGIN - 0.5).is_empty());
    let above = |rows: &[(String, f64, f64)]| rows.iter().filter(|r| r.2 > rect[3] + MARGIN).map(|r| r.0.clone()).collect::<Vec<_>>();
    assert_eq!(above(&rows(&page)), above(&original));
}

#[test]
fn on_a_page_with_margins_text_may_flow_past_the_foot_for_the_next_page() {
    let (a, _) = (300..2000).step_by(10).map(|n| paragraph(&words(0, n), 760.0, 0.0)).find(|(_, end)| *end < 40.0).unwrap();
    let mut page = Page::open(&a);
    page.s.apply(page.id, Edit::SetPageMargins { pages: vec![0], margins: [72.0, 72.0, 36.0, 72.0] }).unwrap();
    let base = page.base();
    let before = page.words();
    let index = page.add_picture([60.0, 400.0, 540.0, 640.0]);
    page.s.apply(page.id, wrap(&base, Vec::new(), vec![index])).unwrap();
    assert_eq!(page.words(), before);
    assert!(near(&page.lines(), [60.0, 400.0, 540.0, 640.0], MARGIN - 0.5).is_empty());
}

#[test]
fn paragraphs_with_the_same_words_all_flow_around_the_picture() {
    let (a, end) = paragraph(&words(0, 40), 700.0, 0.0);
    let (b, end) = paragraph(&words(0, 40), end - LEAD, 0.0);
    let (c, _) = paragraph(&words(0, 40), end - LEAD, 0.0);
    let mut page = Page::open(&format!("{a}{b}{c}"));
    wraps_cleanly(&mut page, [340.0, 580.0, 540.0, 680.0]);
}

/// A paragraph's last row, short and at the left, is not under the narrow heading a picture covers,
/// but it moves down with the rest of its paragraph: no two rows of it end up overlapping.
#[test]
fn a_paragraph_under_a_narrow_heading_moves_whole_below_the_picture() {
    let (a, end) = paragraph(&words(0, 40), 700.0, 18.0);
    let (b, _) = paragraph(&words(40, 30), end - LEAD, 18.0);
    let content = format!("BT /F1 10 Tf 1 0 0 1 280 715 Tm (Title) Tj ET\n{a}{b}");
    let mut page = Page::open(&content);
    let before = page.lines();
    let base = page.base();
    let rect = [250.0, 712.0, 350.0, 762.0];
    let index = page.add_picture(rect);
    page.s.apply(page.id, wrap(&base, vec![index], Vec::new())).unwrap();
    let after = page.lines();
    assert!(near(&after, rect, 0.5).is_empty(), "text under the picture: {:?}", near(&after, rect, 0.5));
    let shift = |text: &str| {
        let was = before.iter().find(|(t, _)| t == text).unwrap().1;
        let now = after.iter().find(|(t, _)| t == text).unwrap().1;
        was[1] - now[1]
    };
    let first = before.iter().find(|(t, _)| t != "Title").unwrap().0.clone();
    let moved = shift(&first);
    assert!(moved > 1.0, "the paragraph moved down: {moved}");
    // Every row of the paragraph moved as far as its first: its short last row too.
    for (text, _) in before.iter().skip(1).take(before.len() - 2) {
        if let Some((_, _)) = after.iter().find(|(t, _)| t == text) {
            let s = shift(text);
            assert!((s - moved).abs() < 0.01 || s.abs() < 0.01, "{text:?} moved {s}, the first row {moved}");
        }
    }
    // No two rows overlap.
    let mut rows: Vec<[f64; 4]> = after.iter().map(|(_, r)| *r).collect();
    rows.sort_by(|a, b| b[3].total_cmp(&a[3]));
    for pair in rows.windows(2) {
        assert!(pair[0][1] >= pair[1][3] - 0.5, "rows overlap: {pair:?}");
    }
}

#[test]
fn moving_text_below_a_picture_past_the_foot_is_refused_unless_the_caller_may_push_it_on() {
    let (a, _) = (300..2000).step_by(10).map(|n| paragraph(&words(0, n), 760.0, 0.0)).find(|(_, end)| *end < 40.0).unwrap();
    let mut page = Page::open(&a);
    let base = page.base();
    let index = page.add_picture([60.0, 400.0, 540.0, 640.0]);
    let before = page.lines();
    let err = page.s.apply(page.id, wrap(&base, vec![index], Vec::new())).unwrap_err().to_string();
    assert!(err.contains("no room"), "{err}");
    assert_eq!(page.lines(), before);
    let words = page.words();
    let leave = Edit::WrapText { page: 0, base: Some(base), around: vec![index], beside: Vec::new(), leave: true };
    page.s.apply(page.id, leave).unwrap();
    assert_eq!(page.words(), words);
    assert!(near(&page.lines(), [60.0, 400.0, 540.0, 640.0], 0.5).is_empty());
}

/// A centred title a picture stands over is laid out in the box it sits in, not given the room up to
/// the page's margin: it goes below the picture rather than beside it past the text's right edge,
/// and everything under it (a short row at the left margin too) moves down with it.
#[test]
fn a_centred_title_flowing_around_a_picture_stays_inside_the_text() {
    let title = "Title of the page and its long subtitle";
    let x = 300.0 - pdfcraft_fonts::helvetica_width(title, 12.0) / 2.0;
    assert!(pdfcraft_fonts::helvetica_width(title, 12.0) > 170.0);
    let (a, end) = paragraph(&words(0, 40), 700.0, 18.0);
    let (b, _) = paragraph(&words(40, 30), end - LEAD, 18.0);
    let content = format!("BT /F1 12 Tf 1 0 0 1 {x} 725 Tm ({title}) Tj ET\n{a}{b}");
    let mut page = Page::open(&content);
    let before = page.lines();
    let base = page.base();
    let rect = [240.0, 722.0, 360.0, 782.0];
    let index = page.add_picture(rect);
    page.s.apply(page.id, wrap(&base, Vec::new(), vec![index])).unwrap();
    let after = page.lines();
    assert_eq!(page.words().len(), before.iter().map(|(t, _)| t.split_whitespace().count()).sum::<usize>());
    assert!(near(&after, rect, 0.5).is_empty(), "text under the picture: {:?}", near(&after, rect, 0.5));
    for (text, r) in &after {
        assert!(r[2] <= RIGHT + 0.5 && r[0] >= LEFT - 0.5 - 18.0 || text == title, "{text:?} lies outside the text: {r:?}");
    }
    let (_, title_box) = after.iter().find(|(t, _)| t == title).unwrap();
    assert!(title_box[2] <= RIGHT + 0.5, "the title ends at {}, past the text's edge", title_box[2]);
    let mut rows: Vec<[f64; 4]> = after.iter().map(|(_, r)| *r).collect();
    rows.sort_by(|a, b| b[3].total_cmp(&a[3]));
    for pair in rows.windows(2) {
        assert!(pair[0][1] >= pair[1][3] - 0.5, "rows overlap: {pair:?}");
    }
}

/// Two paragraphs joined (the second emptied, the first written with both texts, one batch as
/// Dokuman sends it): no word is lost, and the paragraph under them keeps its distance.
#[test]
fn a_batch_that_joins_two_paragraphs_keeps_what_is_below() {
    let mut page = Page::open(&three_paragraphs());
    let blocks = page.s.get(page.id).unwrap().text_blocks(0);
    let gap = blocks[1].rect[1] - blocks[2].rect[3];
    let words = page.words();
    let style = BlockStyle { push_below: true, ..Default::default() };
    let text = format!("{} {}", blocks[0].reflow_text.trim_end(), blocks[1].reflow_text);
    let edits = vec![
        Edit::EditTextBlock { page: 0, block: 1, text: String::new(), style: style.clone() },
        Edit::EditTextBlock { page: 0, block: 0, text, style },
    ];
    page.s.apply(page.id, Edit::Batch { label: "Delete text".into(), edits }).unwrap();
    assert_eq!(page.words(), words);
    let now = page.s.get(page.id).unwrap().text_blocks(0);
    assert_eq!(now.len(), blocks.len() - 1);
    assert!((now[0].rect[1] - now[1].rect[3] - gap).abs() < 0.2, "{} {gap}", now[0].rect[1] - now[1].rect[3]);
}

/// How wide the two weights of [`two_weights`] draw a letter more than Helvetica does, in
/// thousandths of the size.
const WIDER: [f64; 2] = [40.0, 0.0];

/// A page of `content` with two weights of a variable font as InDesign writes them: both fonts,
/// `F1` (the bold one) and `F2`, have the same `/BaseFont`, and only their widths differ. Code 9 is a tab.
fn two_weights(content: &str) -> Vec<u8> {
    let font = |wider: f64| {
        let width = |c: u8| if c < 32 { 0.0 } else { pdfcraft_fonts::helvetica_width(&char::from(c).to_string(), 1000.0) + wider };
        let widths: Vec<String> = (9..127).map(|c| format!("{:.0}", width(c))).collect();
        format!(
            "<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+MadeUpVariable /Encoding /WinAnsiEncoding /FirstChar 9 /LastChar 126 /Widths [{}] \
             /ToUnicode 7 0 R >>",
            widths.join(" ")
        )
    };
    let map = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n1 begincodespacerange\n<00> <FF>\nendcodespacerange\n\
               1 beginbfchar\n<09> <0009>\nendbfchar\n1 beginbfrange\n<20> <7E> <0020>\nendbfrange\nendcmap end end";
    file(vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R /F2 6 0 R >> >> >>".to_owned(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        font(WIDER[0]),
        font(WIDER[1]),
        format!("<< /Length {} >>\nstream\n{map}\nendstream", map.len()),
    ])
}

/// Three items of an exercise from `top` down: a bold number and a tab, then the text in the
/// regular weight, going on under itself in a second row, and an instruction over them.
fn exercise(top: f64) -> String {
    let mut s = format!("BT /F1 10 Tf 1 0 0 1 55 {top} Tm (c\t) Tj 1 0 0 1 72 {top} Tm (Listen again and match each item to a person.) Tj\n");
    let rows = [
        ["The first person usually wakes up very early on most days and", "takes the bus to school."],
        ["The second person relaxes in the evening by watching films", "after school with friends."],
        ["The third person sometimes does the chores or runs the", "errands in the afternoons."],
    ];
    for (i, [a, b]) in rows.iter().enumerate() {
        let y = top - 16.0 - 30.0 * i as f64;
        s.push_str(&format!(
            "/F1 10 Tf 1 0 0 1 72 {y} Tm ({}\t) Tj /F2 10 Tf 1 0 0 1 89 {y} Tm ({a} ) Tj 1 0 0 1 89 {} Tm ({b} ) Tj\n",
            i + 1,
            y - 13.0
        ));
    }
    s + "ET\n"
}

fn open_bytes(bytes: Vec<u8>) -> Page {
    let mut s = Session::new();
    let id = s.open("weights.pdf", None, Arc::new(bytes), None).unwrap();
    Page { s, id }
}

/// Two weights of a variable font under one font name (Dokuman: an exercise of a school book)
/// were taken for one font: an item was rewritten in the bold of its number.
#[test]
fn a_bold_number_does_not_make_the_text_after_it_bold() {
    let mut page = open_bytes(two_weights(&exercise(700.0)));
    let fonts = |page: &Page| {
        let cos = &page.s.get(page.id).unwrap().editor.as_ref().unwrap().cos;
        let mut out: Vec<(String, String)> = Vec::new();
        for l in pdfcraft_edit::text_lines(cos, 0).unwrap() {
            out.extend(l.text.split_whitespace().map(|w| (w.to_owned(), l.font.clone())));
        }
        out.sort();
        out
    };
    let before = fonts(&page);
    assert!(before.contains(&("2".into(), "F1".into())) && before.contains(&("second".into(), "F2".into())), "{before:?}");
    wraps_cleanly(&mut page, [260.0, 640.0, 360.0, 690.0]);
    assert_eq!(fonts(&page), before, "each word in its own font");
}

/// The second row of an item whose number stands before a tab is under its text: it was read as
/// a paragraph of its own, so a rewrap left the item's last word alone on a row over it.
#[test]
fn a_numbered_item_goes_on_under_its_text() {
    let page = open_bytes(two_weights(&exercise(700.0)));
    let texts: Vec<String> =
        page.s.get(page.id).unwrap().text_blocks(0).iter().map(|b| b.text.split_whitespace().collect::<Vec<_>>().join(" ")).collect();
    assert_eq!(
        texts,
        [
            "c Listen again and match each item to a person.",
            "1 The first person usually wakes up very early on most days and takes the bus to school.",
            "2 The second person relaxes in the evening by watching films after school with friends.",
            "3 The third person sometimes does the chores or runs the errands in the afternoons.",
        ]
    );
}

/// Blanks to fill in stay where they are drawn: a row with one can't flow, and the page is as it was.
#[test]
fn text_with_blanks_to_fill_in_does_not_flow() {
    let content = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (The capital of this country) Tj 1 0 0 1 260 700 Tm (a large city by the sea, and people) Tj \
         1 0 0 1 72 688 Tm (go there in summer to swim and to eat fish in the evening.) Tj ET 0.5 w 189 699 m 254 699 l S\n";
    let mut page = Page::open(content);
    let base = page.base();
    let before = page.lines();
    let index = page.add_picture([80.0, 680.0, 120.0, 700.0]);
    let err = page.s.apply(page.id, wrap(&base, Vec::new(), vec![index])).unwrap_err().to_string();
    assert!(err.contains("blanks to fill in"), "{err}");
    assert_eq!(page.lines(), before);
}

/// Text that would go on over the page number and under it has no room on the page: it did, the
/// number standing between two rows.
#[test]
fn text_does_not_go_on_past_the_page_number() {
    // Short rows under the paragraph: they pass beside the number, which stands in the middle.
    let (mut a, mut end) = paragraph(&words(0, 200), 390.0, 0.0);
    for n in 0..5 {
        let (row, below) = paragraph(&words(n * 7, 3), end - LEAD, 0.0);
        a.push_str(&row);
        end = below;
    }
    // The number stands two rows under the text, in the middle, as on the next page.
    let number = |n: u8| format!("BT /F1 10 Tf 1 0 0 1 297 {} Tm ({n}) Tj ET\n", end - 2.0 * LEAD);
    let sheet = |contents: usize| {
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents {contents} 0 R /Resources << /Font << /F1 7 0 R >> >> >>")
    };
    let stream = |text: String| format!("<< /Length {} >>\nstream\n{text}\nendstream", text.len());
    let mut page = open_bytes(file(vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_owned(),
        sheet(5),
        sheet(6),
        stream(format!("{a}{}", number(7))),
        stream(number(8)),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_owned(),
    ]));
    let base = page.base();
    let rect = [200.0, 280.0, 360.0, 360.0];
    let index = page.add_picture(rect);
    let before = page.lines();
    let err = page.s.apply(page.id, wrap(&base, Vec::new(), vec![index])).unwrap_err().to_string();
    assert!(err.contains("no room"), "{err}");
    assert_eq!(page.lines(), before);
}
