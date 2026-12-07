//! A list item whose rows after the first open with spaces, which stand them under the item's
//! text rather than its number (a lesson book's "2. … ⏎     süreci ile … ⏎     ……"). Colouring
//! one word ran the whole item into one row far off the page, and typing a word started the
//! wrapped rows under the number with the spaces as a gap in the middle of a row.

use super::*;

/// A page showing `content` with font `/T1`, every glyph half an em wide.
fn page(content: &str) -> Document {
    let widths = vec!["500"; 91].join(" ");
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /T1 5 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!(
            "<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+Times /FirstChar 32 /LastChar 122 /Widths [{widths}] /Encoding /WinAnsiEncoding >>"
        ),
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

/// Three rows 12 pt apart, all drawn from x = 72; the second and third open with four spaces
/// (20 pt), and each row's first word would not have fitted on the row before.
const ITEM: &str = "BT /T1 10 Tf 1 0 0 1 72 700 Tm (2. aaaaaaa bbbbbbb ccccccc ddddddd) Tj \
                    1 0 0 1 72 688 Tm (    eeeeeee fffffff.) Tj \
                    1 0 0 1 72 676 Tm (    ..............................) Tj ET";

fn colour(range: std::ops::Range<usize>) -> text::BlockStyle {
    let range = text::RangeStyle {
        range,
        family: None,
        resource: None,
        size: None,
        color: Some([1.0, 0.0, 0.0]),
        underline: None,
        char_spacing: None,
        scale: None,
        bold: None,
        italic: None,
    };
    text::BlockStyle { ranges: vec![range], push_below: true, ..Default::default() }
}

/// Each row's baseline, where its letters start, and its letters (white space left out: a row
/// may be drawn in several pieces).
fn rows(doc: &Document) -> Vec<(f64, f64, String)> {
    let mut rows: std::collections::BTreeMap<i64, (f64, Vec<(f64, String)>)> = std::collections::BTreeMap::new();
    for l in text::text_lines(doc, 0).unwrap() {
        let row = rows.entry(-(l.baseline()[1] * 10.0).round() as i64).or_insert((f64::INFINITY, Vec::new()));
        row.0 = row.0.min(l.visible_left());
        row.1.push((l.rect[0], l.text.trim().to_owned()));
    }
    rows.into_iter()
        .map(|(y, (left, mut parts))| {
            parts.sort_by(|a, b| a.0.total_cmp(&b.0));
            (-y as f64 / 10.0, (left * 10.0).round() / 10.0, parts.into_iter().map(|p| p.1.replace(' ', "")).collect::<String>())
        })
        .collect()
}

#[test]
fn the_reflow_text_leaves_out_the_spaces_a_wrapped_row_opens_with() {
    let doc = page(ITEM);
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    assert_eq!(blocks[0].reflow_text, "2. aaaaaaa bbbbbbb ccccccc ddddddd eeeeeee fffffff. ..............................");
}

/// Colouring a word keeps every row where it was; only the word changes colour.
#[test]
fn colouring_a_word_of_an_item_indented_with_spaces_keeps_its_rows() {
    let mut doc = page(ITEM);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    let at = block.reflow_text.find("fffffff").unwrap();
    text::rewrite_block(&mut doc, 0, 0, Some(&block.reflow_text), &colour(at..at + 7)).unwrap();
    let doc = reopen(&doc);
    let rows = rows(&doc);
    assert_eq!(
        rows,
        [
            (700.0, 72.0, "2.aaaaaaabbbbbbbcccccccddddddd".to_owned()),
            (688.0, 92.0, "eeeeeeefffffff.".to_owned()),
            (676.0, 92.0, "..............................".to_owned()),
        ]
    );
    let red = text::text_lines(&doc, 0).unwrap().into_iter().filter(|l| l.color == [1.0, 0.0, 0.0]).map(|l| l.text).collect::<Vec<_>>();
    assert_eq!(red, ["fffffff"]);
}

/// A word typed into the first row wraps its last word to the second row, which still starts
/// under the item's text, with one space before the words that were there.
#[test]
fn typing_in_the_first_row_keeps_the_hanging_indent() {
    let mut doc = page(ITEM);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    let draft = block.reflow_text.replacen("bbbbbbb", "bbbbbbb xxxxx", 1);
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle { push_below: true, ..Default::default() }).unwrap();
    let doc = reopen(&doc);
    let lines = text::text_lines(&doc, 0).unwrap();
    let second = lines.iter().find(|l| l.text.contains("ddddddd")).expect("the wrapped word");
    assert!((second.visible_left() - 92.0).abs() < 0.01, "{lines:?}");
    assert!(second.text.contains("ddddddd eeeeeee"), "{lines:?}");
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks[0].reflow_text.split_whitespace().collect::<Vec<_>>(), draft.split_whitespace().collect::<Vec<_>>());
}

/// The check every paragraph rewrite passes before it is kept: a rewrite that lost a word, or
/// drew one off the page, is refused with the letters it lost.
#[test]
fn a_rewrite_that_loses_or_misplaces_letters_is_refused() {
    let doc = page(ITEM);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    let check = text::KeptText::before(&doc, 0, 0, Some(&block.reflow_text), &text::BlockStyle::default()).unwrap().unwrap();
    // The draft as asked: accepted.
    let mut kept = doc.clone();
    text::rewrite_block_with_limit(&mut kept, 0, 0, Some(&block.reflow_text), &text::BlockStyle::default(), 240).unwrap();
    check.after(&kept, 0).unwrap();
    // A word lost.
    let mut lost = doc.clone();
    let short = block.reflow_text.replacen("ddddddd ", "", 1);
    text::rewrite_block_with_limit(&mut lost, 0, 0, Some(&short), &text::BlockStyle::default(), 240).unwrap();
    let error = check.after(&lost, 0).unwrap_err().to_string();
    assert!(error.contains("\"d\""), "{error}");
    // The paragraph moved past the page's right edge.
    let mut away = doc.clone();
    let moved = text::BlockStyle { offset: Some([700.0, 0.0]), ..Default::default() };
    text::rewrite_block_with_limit(&mut away, 0, 0, Some(&block.reflow_text), &moved, 240).unwrap();
    assert!(check.after(&away, 0).is_err());
}
