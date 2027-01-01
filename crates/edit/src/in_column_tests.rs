//! A paragraph set to the left, justified or indented stays set as it was in all else (Dokuman): in
//! the column it stands in, with its first row's indent, a list item's hanging rows and its
//! justification. Taken from the rows as they stood, its right edge moved in with every step.
use std::sync::Arc;

use pdfcraft_cos::Document;

use super::*;
use crate::added::Align;

pub(super) const LEFT: f64 = 72.0;
pub(super) const EDGE: f64 = 372.0;
/// Every glyph is half an em wide: 5 points at 10 Tf.
const GLYPH: f64 = 5.0;

/// A page of `rows`, each a (start, text, stretched to `EDGE`), 12 points apart from 700 down.
pub(super) fn page(rows: &[(f64, &str, bool)]) -> Document {
    let mut content = String::from("BT /F1 10 Tf\n");
    for (index, (left, text, stretched)) in rows.iter().enumerate() {
        let spaces = text.matches(' ').count() as f64;
        let tw = if *stretched { (EDGE - left - text.chars().count() as f64 * GLYPH) / spaces } else { 0.0 };
        content.push_str(&format!("1 0 0 1 {left} {} Tm {tw} Tw ({text}) Tj\n", 700.0 - 12.0 * index as f64));
    }
    content.push_str("ET");
    let widths = vec!["500"; 91].join(" ");
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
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
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    Document::open(Arc::new(out)).unwrap()
}

/// Two justified paragraphs with an indented first row, one under the other.
pub(super) fn justified() -> Document {
    page(&[
        (LEFT + 24.0, "The quick brown fox jumps over a lazy dog and then", true),
        (LEFT, "the whole of the family goes home for a warm dinner that", true),
        (LEFT, "was made by the youngest.", false),
        (LEFT + 24.0, "Another day the same fox comes by and it asks them", true),
        (LEFT, "whether there is a place left at the table for a friend", true),
        (LEFT, "who was hungry too.", false),
    ])
}

/// Each row of paragraph `block`: where it starts and ends, and its text.
pub(super) fn rows(doc: &Document, block: usize) -> Vec<(f64, f64, String)> {
    let lines = text::text_lines(doc, 0).unwrap();
    let blocks = text::text_blocks(doc, 0).unwrap();
    let row = |row: &Vec<usize>| {
        let of = row.iter().map(|i| &lines[*i]);
        (
            of.clone().map(|l| l.rect[0]).fold(f64::INFINITY, f64::min),
            of.clone().map(|l| l.rect[2]).fold(f64::NEG_INFINITY, f64::max),
            of.map(|l| l.text.trim()).collect::<Vec<_>>().join(" "),
        )
    };
    blocks[block].rows.iter().map(row).collect()
}

/// Rewrites the first paragraph as it reads, as Dokuman sends a change of its formatting.
fn set(doc: &mut Document, style: text::BlockStyle) {
    let text = text::text_blocks(doc, 0).unwrap()[0].reflow_text.clone();
    let style = text::BlockStyle { push_below: true, paragraphs: true, list_item: true, ..style };
    text::rewrite_block(doc, 0, 0, Some(&text), &style).unwrap();
}

fn align(doc: &mut Document, align: Align) {
    set(doc, text::BlockStyle { align: Some(align), ..Default::default() });
}

pub(super) fn near(a: &[(f64, f64, String)], b: &[(f64, f64, String)]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a.0 - b.0).abs() < 0.5 && (a.1 - b.1).abs() < 1.0 && a.2 == b.2)
}

#[test]
fn justified_after_left_the_rows_reach_the_edge_they_reached_before() {
    let mut doc = justified();
    let before = rows(&doc, 0);
    assert_eq!(before.len(), 3, "{before:?}");
    align(&mut doc, Align::Left);
    let left = rows(&doc, 0);
    assert!(left[0].1 < EDGE - 5.0 && left[1].1 < EDGE - 5.0, "it is set ragged: {left:?}");
    assert!(left.iter().zip(&before).all(|(l, b)| (l.0 - b.0).abs() < 0.5 && l.2 == b.2), "{left:?}");
    align(&mut doc, Align::Justify);
    let again = rows(&doc, 0);
    assert!(near(&again, &before), "{again:?}\n{before:?}");
}

#[test]
fn an_indent_moves_every_row_as_far_and_the_paragraph_stays_justified() {
    let mut doc = justified();
    let before = rows(&doc, 0);
    let step = |doc: &mut Document, indent: f64| set(doc, text::BlockStyle { indent: Some(indent), ..Default::default() });
    for times in 1..=3 {
        step(&mut doc, 18.0);
        let now = rows(&doc, 0);
        let by = 18.0 * f64::from(times);
        assert!((now[0].0 - before[0].0 - by).abs() < 0.1, "the first row keeps its own indent: {now:?}");
        assert!(now[1..].iter().all(|r| (r.0 - LEFT - by).abs() < 0.1), "{now:?}");
        assert!(now[..now.len() - 1].iter().all(|r| (r.1 - EDGE).abs() < 1.0), "stretched to the same edge: {now:?}");
    }
    for _ in 0..3 {
        step(&mut doc, -18.0);
    }
    // Not word for word: wrapped anew, a row may take a word more than the source gave it (the
    // session gives the very page back).
    let again = rows(&doc, 0);
    assert!((again[0].0 - before[0].0).abs() < 0.1 && again[1..].iter().all(|r| (r.0 - LEFT).abs() < 0.1), "{again:?}");
    assert!(again[..again.len() - 1].iter().all(|r| (r.1 - EDGE).abs() < 1.0), "{again:?}");
}

#[test]
fn a_list_item_set_to_the_left_or_indented_keeps_its_hanging_rows() {
    let item = [(LEFT, "3. The quick brown fox jumps over a lazy dog and then it", false), (LEFT + 15.0, "goes home for a warm dinner.", false)];
    let mut doc = page(&item);
    align(&mut doc, Align::Left);
    let now = rows(&doc, 0);
    assert!((now[0].0 - LEFT).abs() < 0.5 && (now[1].0 - LEFT - 15.0).abs() < 0.5, "{now:?}");
    set(&mut doc, text::BlockStyle { indent: Some(18.0), ..Default::default() });
    let now = rows(&doc, 0);
    assert!((now[0].0 - LEFT - 18.0).abs() < 0.5 && now[1..].iter().all(|r| (r.0 - LEFT - 33.0).abs() < 0.5), "{now:?}");
}

/// Text set to the right starts anywhere: set to the left, its rows start at one edge.
#[test]
fn text_set_to_the_right_goes_to_the_left_edge() {
    let mut doc =
        page(&[(LEFT, "The quick brown fox jumps over a lazy dog and then it runs", false), (LEFT + 150.0, "home for a warm dinner by it.", false)]);
    align(&mut doc, Align::Right);
    align(&mut doc, Align::Left);
    let now = rows(&doc, 0);
    assert!(now.len() == 2 && (now[0].0 - now[1].0).abs() < 0.5, "{now:?}");
}
