//! Links go with the words they lie over: added ones and those a file came with.

use crate::{BlockStyle, DocId, Edit, LinkAction, LinkItem, LinkStyle, RangeStyle, Session, TextAlign};

const LEFT: f64 = 72.0;
const RIGHT: f64 = 372.0;

const FIRST: &str = "Charlie and I thank our partner people for the trust they have placed in us over all of the many years.";

/// The rows of `text` in 12 pt Helvetica from `top` down, broken at `RIGHT`.
fn rows(text: &str, top: f64) -> (String, f64) {
    let width = |s: &str| pdfcraft_fonts::helvetica_width(s, 12.0);
    let mut rows: Vec<String> = vec![String::new()];
    for word in text.split(' ') {
        let row = rows.last_mut().unwrap();
        let tried = if row.is_empty() { word.to_owned() } else { format!("{row} {word}") };
        if width(&tried) > RIGHT - LEFT {
            rows.push(word.into());
        } else {
            *row = tried;
        }
    }
    let count = rows.len();
    let drawn = rows.iter().enumerate().map(|(i, r)| format!("BT /F1 12 Tf 1 0 0 1 {LEFT} {} Tm ({r}) Tj ET\n", top - 14.0 * i as f64)).collect();
    (drawn, top - 14.0 * count as f64)
}

/// A file with a page for each of `pages` (its content, and its annotations).
fn file(pages: &[(String, String)]) -> Vec<u8> {
    let count = pages.len();
    let kids: String = (0..count).map(|i| format!("{} 0 R ", 4 + 2 * i)).collect();
    let mut objs = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {count} >>"),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_owned(),
    ];
    for (i, (content, annots)) in pages.iter().enumerate() {
        objs.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 444 400] /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> /Annots [{annots}] >>",
            5 + 2 * i
        ));
        objs.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()));
    }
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

/// A page of [`FIRST`], a second paragraph and a picture-like link over nothing.
fn open(annots: &str) -> (Session, DocId) {
    let (first, below) = rows(FIRST, 340.0);
    let (second, _) = rows("Another paragraph with a second address stands here.", below - 14.0);
    let pages = [(format!("{first}{second}"), annots.to_owned()), (rows("The next page has its own text.", 340.0).0, String::new())];
    let mut s = Session::default();
    let id = s.open("links.pdf", None, file(&pages).into(), None).unwrap();
    (s, id)
}

/// The boxes of `word` on `page`, as the page draws it now.
fn word_box(s: &Session, id: DocId, page: usize, word: &str) -> [f64; 4] {
    let doc = s.get(id).unwrap();
    for line in doc.text_lines(page).iter() {
        let width = |s: &str| pdfcraft_fonts::helvetica_width(s, line.size);
        if let Some(at) = line.text.find(word) {
            let from = line.rect[0] + width(&line.text[..at]);
            return [from, line.rect[1], from + width(word), line.rect[3]];
        }
    }
    panic!("no {word} on page {page}");
}

fn links(s: &Session, id: DocId) -> Vec<LinkItem> {
    s.get(id).unwrap().links().to_vec()
}

fn assert_over(link: &LinkItem, page: usize, word: [f64; 4]) {
    assert_eq!(link.page, page);
    assert!(link.rect.iter().zip(word).all(|(a, b)| (a - b).abs() < 1.0), "the link is at {:?}, its words at {word:?}", link.rect);
}

fn add(s: &mut Session, id: DocId, word: &str) {
    let rect = word_box(s, id, 0, word);
    let action = LinkAction::Uri(format!("https://example.com/{}", word.replace(' ', "-")));
    s.apply(id, Edit::AddLink { page: 0, rect, action, style: LinkStyle::default() }).unwrap();
}

fn type_first(s: &mut Session, id: DocId, text: &str, style: BlockStyle) {
    let style = BlockStyle { push_below: true, paragraphs: text.contains('\n'), ..style };
    s.apply(id, Edit::EditTextBlock { page: 0, block: 0, text: text.into(), style }).unwrap();
}

#[test]
fn a_link_moves_with_its_words_and_undo_puts_it_back() {
    let (mut s, id) = open("<< /Type /Annot /Subtype /Link /Rect [380 20 430 70] /Border [0 0 0] /A << /S /URI /URI (https://example.com/qr) >> >>");
    add(&mut s, id, "partner");
    add(&mut s, id, "second address");
    let before = links(&s, id);

    type_first(&mut s, id, &format!("Yes {FIRST}"), BlockStyle::default());
    let now = links(&s, id);
    assert_eq!(now.len(), 3);
    assert_eq!(now[0], before[0], "the link over a picture stays");
    assert!(now[1].rect[0] > before[1].rect[0] + 5.0);
    assert_over(&now[1], 0, word_box(&s, id, 0, "partner"));

    // On to the next row, and the paragraph below moves down.
    type_first(&mut s, id, &format!("Indeed, and for as long as we can say it at all, once more {FIRST}"), BlockStyle::default());
    let now = links(&s, id);
    assert_eq!(now.len(), 3);
    assert!(now[1].rect[1] < before[1].rect[1] - 10.0 && now[2].rect[1] < before[2].rect[1] - 10.0, "{now:?}");
    assert_over(&now[1], 0, word_box(&s, id, 0, "partner"));
    assert_over(&now[2], 0, word_box(&s, id, 0, "second address"));

    s.undo(id).unwrap();
    s.undo(id).unwrap();
    assert_eq!(links(&s, id), before);
    s.redo(id).unwrap();
    assert_over(&links(&s, id)[1], 0, word_box(&s, id, 0, "partner"));
}

#[test]
fn a_link_whose_words_wrap_is_a_box_on_each_row_and_one_whose_words_go_is_gone() {
    let (mut s, id) = open("");
    add(&mut s, id, "partner people");
    add(&mut s, id, "trust");
    let mut wrapped = 0;
    let mut start = String::new();
    for _ in 0..40 {
        start.push_str("a ");
        type_first(&mut s, id, &format!("{start}{FIRST}"), BlockStyle::default());
        let doc = s.get(id).unwrap();
        let one = doc.text_lines(0).iter().any(|l| l.text.contains("partner people"));
        let own: Vec<LinkItem> =
            links(&s, id).into_iter().filter(|l| l.action == LinkAction::Uri("https://example.com/partner-people".into())).collect();
        if !one {
            wrapped += 1;
            assert_eq!(own.len(), 2, "{own:?}");
        }
        if own.len() == 2 {
            assert_over(&own[0], 0, word_box(&s, id, 0, "partner"));
            assert_over(&own[1], 0, word_box(&s, id, 0, "people"));
        } else {
            assert_over(&own[0], 0, word_box(&s, id, 0, "partner people"));
        }
    }
    assert!(wrapped > 0, "never wrapped between the two words");

    type_first(&mut s, id, &FIRST.replace("our partner people", "our people"), BlockStyle::default());
    let now = links(&s, id);
    assert!(now.iter().any(|l| l.rect[0] < word_box(&s, id, 0, "people")[0] + 1.0), "people keeps its link");
    type_first(&mut s, id, &FIRST.replace("trust ", ""), BlockStyle::default());
    assert!(links(&s, id).iter().all(|l| l.action != LinkAction::Uri("https://example.com/trust".into())), "{:?}", links(&s, id));
}

#[test]
fn links_follow_formatting_and_the_changes_that_take_it_back() {
    let (mut s, id) = open("");
    add(&mut s, id, "partner");
    let before = links(&s, id)[0].rect;
    let at = FIRST.find("Charlie").unwrap();
    let bigger = RangeStyle { range: at..at + 7, size: Some(20.0), ..Default::default() };
    type_first(&mut s, id, FIRST, BlockStyle { ranges: vec![bigger], ..Default::default() });
    assert_over(&links(&s, id)[0], 0, word_box(&s, id, 0, "partner"));
    s.undo(id).unwrap();

    type_first(&mut s, id, FIRST, BlockStyle { align: Some(TextAlign::Right), width: Some(RIGHT - LEFT), ..Default::default() });
    assert!(
        (links(&s, id)[0].rect[0] - before[0]).abs() > 2.0,
        "{:?}",
        s.get(id).unwrap().text_lines(0).iter().map(|l| (l.text.clone(), l.rect)).collect::<Vec<_>>()
    );
    assert_over(&links(&s, id)[0], 0, word_box(&s, id, 0, "partner"));
    type_first(&mut s, id, FIRST, BlockStyle { align: Some(TextAlign::Left), width: Some(RIGHT - LEFT), ..Default::default() });
    assert_over(&links(&s, id)[0], 0, word_box(&s, id, 0, "partner"));
    assert!((links(&s, id)[0].rect[0] - before[0]).abs() < 1.0);
}

#[test]
fn a_link_goes_on_to_the_next_page_with_its_words() {
    let filler: String = (0..20).map(|i| rows(&format!("Row {i} of the long text."), 340.0 - 14.0 * i as f64).0).collect();
    let (last, _) = rows("The last row has an address in it.", 40.0);
    let note = "<< /Type /Annot /Subtype /Text /Rect [400 300 420 320] /Contents (Hi) >>";
    let link = "<< /Type /Annot /Subtype /Link /Rect [180 37 223 49] /QuadPoints [180 49 223 49 180 37 223 37] /Border [0 0 0] /A << /S /URI /URI (https://example.com) >> >>";
    let pages = [(format!("{filler}{last}"), format!("{link} {note}")), (rows("The next page has its own text.", 340.0).0, String::new())];
    let mut s = Session::default();
    let id = s.open("flow.pdf", None, file(&pages).into(), None).unwrap();
    let before = links(&s, id);
    assert_eq!(before[0].page, 0);
    // Enter pressed a few times in the first row, as the window sends it.
    let style = BlockStyle { push_below: true, paragraphs: true, ..Default::default() };
    let text = s.get(id).unwrap().text_blocks(0)[0].reflow_text.clone();
    let typed = Edit::EditTextBlock { page: 0, block: 0, text: text.replacen("Row 0", "Row\n\n\n0", 1), style };
    s.apply(id, Edit::Batch { label: "Type".into(), edits: vec![typed, Edit::PushToNextPage { page: 0 }] }).unwrap();
    assert!(s.get(id).unwrap().text_lines(1).iter().any(|l| l.text.contains("an address")), "the row went on");
    let now = links(&s, id);
    assert_eq!(now.len(), 1, "{now:?}");
    let word = word_box(&s, id, 1, "address");
    assert_eq!(now[0].page, 1);
    assert!(now[0].rect[0] < word[0] + 2.0 && now[0].rect[2] > word[2] - 2.0 && (now[0].rect[1] - word[1]).abs() < 3.0, "{now:?} {word:?}");
    // The note's number on its page is one less now.
    assert_eq!(s.get(id).unwrap().info.annotations.iter().map(|a| (a.page, a.index)).collect::<Vec<_>>(), [(0, 0)]);
    s.undo(id).unwrap();
    assert_eq!(links(&s, id), before);
    assert_eq!(s.get(id).unwrap().info.annotations[0].index, 1);
}
