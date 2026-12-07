//! Headings over their paragraphs (Dokuman): a heading in a larger or bolder style than the
//! paragraph under it is a paragraph of its own when it stands further above than the
//! paragraph's rows stand apart, or opens with a section number, while a paragraph opening with a
//! bold run-in word stays one. And a paragraph's rows that a rewrite set a little narrower or
//! wider each (`Tz`) stay one paragraph, and the text after it is not measured as part of a draft.

use super::*;

/// A page showing `content` with `/R` (Times) and `/B` (Times-Bold), every glyph half an em wide.
fn page(content: &str) -> Document {
    let widths = vec!["500"; 91].join(" ");
    let font = |name: &str| {
        format!("<< /Type /Font /Subtype /TrueType /BaseFont /{name} /FirstChar 32 /LastChar 122 /Widths [{widths}] /Encoding /WinAnsiEncoding >>")
    };
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /R 5 0 R /B 6 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        font("ABCDEF+Times"),
        font("ABCDEF+Times-Bold"),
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

/// Rows of `/R` 10 Tf at 72 pt from `top` down, 12 pt apart.
fn body(top: f64, rows: &[&str]) -> String {
    rows.iter().enumerate().map(|(i, row)| format!(" /R 10 Tf 1 0 0 1 72 {} Tm ({row}) Tj", top - 12.0 * i as f64)).collect()
}

const BODY: [&str; 3] = ["aaaa bbbb cccc dddd eeee ffff gggg", "hhhh iiii jjjj kkkk llll mmmm nnnn", "oooo pppp"];

fn block_texts(doc: &Document) -> Vec<String> {
    text::text_blocks(doc, 0).unwrap().into_iter().map(|b| b.text.trim().to_owned()).collect()
}

/// A numbered heading one leading above its paragraph is a paragraph of its own.
#[test]
fn a_numbered_heading_is_not_the_first_row_of_its_paragraph() {
    let doc = page(&format!("BT /B 12 Tf 1 0 0 1 72 712 Tm (3.5. Agents) Tj{} ET", body(700.0, &BODY)));
    let texts = block_texts(&doc);
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert_eq!(texts[0], "3.5. Agents");
}

/// A heading with no number stands further above its paragraph than the paragraph's rows stand
/// apart: a paragraph of its own. One that stands as near as a row does is left with it.
#[test]
fn a_heading_further_above_than_the_leading_is_not_the_first_row_of_its_paragraph() {
    let doc = page(&format!("BT /B 12 Tf 1 0 0 1 72 715 Tm (Agents) Tj{} ET", body(700.0, &BODY)));
    let texts = block_texts(&doc);
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert_eq!(texts[0], "Agents");
}

/// A paragraph that opens with a bold run-in word shares the regular style with the row under it:
/// one paragraph, even when its first row stands a little further above.
#[test]
fn a_paragraph_opening_with_a_bold_run_in_word_stays_one() {
    let first = "BT /B 10 Tf 1 0 0 1 72 714 Tm (Note.) Tj /R 10 Tf 1 0 0 1 102 714 Tm (qqqq rrrr ssss tttt uuuu) Tj";
    let doc = page(&format!("{first}{} ET", body(700.0, &BODY)));
    let texts = block_texts(&doc);
    assert_eq!(texts.len(), 1, "{texts:?}");
}

/// A rewrite sets each run of a paragraph a little narrower or wider (`Tz`) to keep its source
/// run's width; rows set at 98.8 % and 99.8 % are still one paragraph.
#[test]
fn rows_a_percent_apart_in_horizontal_scaling_are_one_paragraph() {
    let rows: String = ["98.8", "99.8", "99.3"]
        .iter()
        .zip(BODY)
        .enumerate()
        .map(|(i, (tz, row))| format!(" {tz} Tz /R 10 Tf 1 0 0 1 72 {} Tm ({row}) Tj", 700 - 12 * i))
        .collect();
    let doc = page(&format!("BT{rows} ET"));
    assert_eq!(block_texts(&doc).len(), 1, "{:?}", block_texts(&doc));
}

/// A paragraph and the one after it in one text object, at a size and colour the rewrite writes
/// rounded (9.999755859 as 9.9998): the draft of an edit to the first is measured without the
/// second, which would push everything below down by the rows it spans.
#[test]
fn the_text_after_a_draft_written_rounded_is_not_measured_as_part_of_it() {
    let content = "1 0 0 -1 0 800 cm .133333 .133333 .133333 rg BT 9.999755859 0 0 -9.999755859 72.0001 80.0001 Tm /R 1 Tf \
                   (zzzz) Tj 0 -2.359822988 Td \
                   (aaaa bbbb cccc dddd eeee ffff gggg) Tj 0 -1.360188961 Td (hhhh iiii jjjj kkkk llll mmmm nnnn) Tj 0 -1.359799027 Td (oooo pppp) Tj \
                   0 -2.359822988 Td (qqqq rrrr ssss tttt uuuu vvvv wwww) Tj 0 -1.360188961 Td (xxxx yyyy) Tj ET";
    let doc = page(content);
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 3, "{blocks:?}");
    let draft = format!("zz {}", blocks[1].reflow_text);
    let layout = text::text_edit_layout(&doc, 0, 1, &draft, &text::BlockStyle::default()).unwrap();
    let rect = layout.draft_rect.unwrap();
    assert!(rect[1] > blocks[2].rect[3] - 0.5, "the draft reaches down to {rect:?}, into the paragraph below at {:?}", blocks[2].rect);
}
