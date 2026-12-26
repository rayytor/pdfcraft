//! Changes of a paragraph's formatting that take each other back give the page back as it was
//! ([`crate::formatting`]), each still an undo step of its own.

use std::sync::Arc;

use crate::{BlockStyle, DocId, Edit, JobDone, RangeStyle, Session, TextAlign};

const LEFT: f64 = 72.0;
const EDGE: f64 = 372.0;

/// A justified paragraph of three rows with an indented first one, every glyph 5 points wide.
fn session() -> (Session, DocId) {
    session_of("")
}

/// The same with `above` drawn first.
fn session_of(above: &str) -> (Session, DocId) {
    let rows = [
        (LEFT + 24.0, "The quick brown fox jumps over a lazy dog and then", true),
        (LEFT, "the whole of the family goes home for a warm dinner that", true),
        (LEFT, "was made by the youngest.", false),
    ];
    let mut content = format!("{above}BT /F1 10 Tf\n");
    for (index, (left, text, stretched)) in rows.iter().enumerate() {
        let tw = if *stretched { (EDGE - left - text.len() as f64 * 5.0) / text.matches(' ').count() as f64 } else { 0.0 };
        content.push_str(&format!("1 0 0 1 {left} {} Tm {tw} Tw ({text}) Tj\n", 700.0 - 12.0 * index as f64));
    }
    content.push_str("ET");
    let widths = vec!["500"; 91].join(" ");
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!("<< /Type /Font /Subtype /TrueType /BaseFont /Times /FirstChar 32 /LastChar 122 /Widths [{widths}] /Encoding /WinAnsiEncoding >>"),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    offs.iter().for_each(|o| out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes()));
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    let mut s = Session::new();
    let id = s.open("a.pdf", None::<String>, Arc::new(out), None).unwrap();
    (s, id)
}

/// Where each run of the page stands, how it is spaced and in what font: what the page draws.
fn page(s: &Session, id: DocId) -> String {
    let d = s.get(id).unwrap();
    d.text_lines(0).iter().map(|l| format!("{:?} {:.3?} {:.3?} {}\n", l.text, l.rect, l.ink, l.base_font)).collect()
}

fn edit(s: &Session, id: DocId, style: BlockStyle) -> Edit {
    let text = s.get(id).unwrap().text_blocks(0)[0].reflow_text.clone();
    Edit::EditTextBlock { page: 0, block: 0, text, style: BlockStyle { push_below: true, paragraphs: true, list_item: true, ..style } }
}

fn set(s: &mut Session, id: DocId, style: BlockStyle) {
    let edit = edit(s, id, style);
    s.apply(id, edit).unwrap();
}

fn align(align: TextAlign) -> BlockStyle {
    BlockStyle { align: Some(align), ..Default::default() }
}

fn indent(by: f64) -> BlockStyle {
    BlockStyle { indent: Some(by), ..Default::default() }
}

fn bold(on: bool) -> BlockStyle {
    BlockStyle { ranges: vec![RangeStyle { range: 4..15, bold: Some(on), ..Default::default() }], ..Default::default() }
}

fn left(s: &Session, id: DocId) -> f64 {
    s.get(id).unwrap().text_blocks(0)[0].rect[0]
}

#[test]
fn changes_that_take_each_other_back_give_the_page_back() {
    let steps: [(&str, Vec<BlockStyle>); 4] = [
        ("left, justified", vec![align(TextAlign::Left), align(TextAlign::Justify)]),
        ("centred, right, justified", vec![align(TextAlign::Center), align(TextAlign::Right), align(TextAlign::Justify)]),
        ("indented", [18.0, 18.0, 18.0, -18.0, -18.0, -18.0].map(indent).to_vec()),
        ("bold", vec![bold(true), bold(false)]),
    ];
    for (name, steps) in steps {
        let (mut s, id) = session();
        let before = page(&s, id);
        let count = steps.len();
        let mut pages = Vec::new();
        for style in steps {
            pages.push(page(&s, id));
            set(&mut s, id, style);
            assert!(page(&s, id) != *pages.last().unwrap(), "{name}: a step changes nothing");
        }
        assert!(page(&s, id) == before, "{name}: not the page it was");
        // Each is an undo step.
        assert_eq!(s.get(id).unwrap().undo_depth(), count, "{name}");
        while let Some(page_then) = pages.pop() {
            s.undo(id).unwrap();
            assert!(page(&s, id) == page_then, "{name}: undo");
        }
    }
}

/// A heading of one row, over that paragraph's column.
#[test]
fn a_heading_set_to_the_left_again_is_as_it_was() {
    let (mut s, id) = session_of("BT /F1 10 Tf 72 730 Td [(A he) 20 (ading)] TJ ET\n");
    let before = page(&s, id);
    for to in [TextAlign::Center, TextAlign::Right, TextAlign::Left] {
        assert_eq!(s.get(id).unwrap().text_blocks(0)[0].text, "A heading");
        set(&mut s, id, align(to));
    }
    assert!(page(&s, id) == before);
}

/// Indented to the middle of the page, it reads as centred, but it is not: the next steps go on.
#[test]
fn a_heading_indented_past_the_middle_of_the_page_goes_on() {
    let (mut s, id) = session_of("BT /F1 10 Tf 72 730 Td (A heading of a few words over it all) Tj ET\n");
    let before = page(&s, id);
    for step in 1..=11 {
        set(&mut s, id, indent(14.0));
        assert!((left(&s, id) - LEFT - 14.0 * f64::from(step)).abs() < 0.1, "step {step}: {}", left(&s, id));
    }
    assert_eq!(s.get(id).unwrap().text_alignment(0, 0), None);
    (0..11).for_each(|_| set(&mut s, id, indent(-14.0)));
    assert!(page(&s, id) == before);
}

/// The same on another thread, where Dokuman makes them, each draft taking the place of the last.
#[test]
fn a_content_job_gives_the_page_back_too() {
    let (mut s, id) = session();
    let before = page(&s, id);
    for (by, replace) in [(18.0, false), (18.0, false), (-18.0, false), (18.0, true), (-36.0, true)] {
        let edits = vec![edit(&s, id, indent(by))];
        let work = s.content_job(id, edits, replace).expect("a job").run();
        assert_eq!(s.finish_content_job(id, work).unwrap(), JobDone::Applied(0));
    }
    assert!(page(&s, id) == before);
}

/// Centred text and text set to the right are indented from the column's margins: the program says how
/// far each time. The paragraph goes back to its indent when it is set to the left again.
#[test]
fn an_indent_outlasts_being_centred() {
    let (mut s, id) = session();
    set(&mut s, id, indent(18.0));
    set(&mut s, id, indent(18.0));
    assert_eq!(s.get(id).unwrap().text_indent(0, 0), 36.0);
    set(&mut s, id, BlockStyle { indent: Some(36.0), ..align(TextAlign::Right) });
    assert_eq!(s.get(id).unwrap().text_alignment(0, 0), Some(TextAlign::Right), "text set to the right says so");
    set(&mut s, id, align(TextAlign::Left));
    assert!((left(&s, id) - LEFT - 36.0).abs() < 0.1, "{}", left(&s, id));
}

/// A word typed after Left is kept when the paragraph is justified again.
#[test]
fn text_typed_in_between_stays() {
    let (mut s, id) = session();
    set(&mut s, id, align(TextAlign::Left));
    let text = s.get(id).unwrap().text_blocks(0)[0].reflow_text.replacen("quick", "quick red", 1);
    let style = BlockStyle { push_below: true, paragraphs: true, list_item: true, ..Default::default() };
    s.apply(id, Edit::EditTextBlock { page: 0, block: 0, text: text.clone(), style }).unwrap();
    set(&mut s, id, align(TextAlign::Justify));
    let d = s.get(id).unwrap();
    let block = &d.text_blocks(0)[0];
    assert_eq!(block.reflow_text, text);
    let lines = d.text_lines(0);
    for row in &block.rows[..block.rows.len() - 1] {
        let end = row.iter().map(|i| lines[*i].rect[2]).fold(0.0, f64::max);
        assert!((end - EDGE).abs() < 1.0, "a row ends at {end}");
    }
}
