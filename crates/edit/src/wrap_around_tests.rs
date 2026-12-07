//! Rows that end early in a paragraph from a file that didn't mark its wraps (Dokuman, lesson
//! books): a row beside a picture is shortened by it, a composer that evens out ragged rows wraps
//! a word that would just have fitted, and lines of verse end where the poet ended them.

use super::*;

/// A page showing `content` with font `/T1`, every glyph half an em wide (5 pt at 10 pt).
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

/// Rows at 72 pt, 12 pt apart from 700 down.
fn rows(rows: &[&str]) -> String {
    let mut s = String::from("BT /T1 10 Tf");
    for (i, row) in rows.iter().enumerate() {
        s.push_str(&format!(" 1 0 0 1 72 {} Tm ({row}) Tj", 700 - 12 * i));
    }
    s.push_str(" ET");
    s
}

/// The first row ends at 167 pt, where a picture stands (from 175 pt): the next row's first word
/// would fit in the paragraph's width (it reaches 232 pt), but not before the picture. That is a
/// wrap, and the rewrite gives the first row only the room up to the picture, the others all of it.
#[test]
fn a_row_shortened_by_a_picture_beside_it_is_a_wrap_and_keeps_its_room() {
    let text = rows(&["aaaa bbbb cccc dddd", "ee ffff gggg hhhh iiii jjjj kkkk", "llll mmmm nnnn oooo pppp qqqq"]);
    let content = format!("{text}\n0.5 g 175 690 60 30 re f");
    let mut doc = page(&content);
    let block = text::text_blocks(&doc, 0).unwrap()[0].clone();
    assert_eq!(block.rows.len(), 3);
    assert!(!block.reflow_text.contains('\n'), "the row beside the picture is a wrap: {:?}", block.reflow_text);
    // Without the picture the same first row is a line of its own: "ee" had room after it.
    let alone = text::text_blocks(&page(&text), 0).unwrap()[0].reflow_text.clone();
    assert!(alone.contains("dddd\nee"), "{alone:?}");

    let draft = format!("zz yy {}", block.reflow_text);
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle::default()).unwrap();
    let after = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(after[0].text.split_whitespace().collect::<Vec<_>>(), draft.split_whitespace().collect::<Vec<_>>());
    let lines = text::text_lines(&doc, 0).unwrap();
    let first: Vec<_> = lines.iter().filter(|l| (694.0..706.0).contains(&l.rect[1]) && !l.text.trim().is_empty()).collect();
    let end = first.iter().map(|l| l.rect[2]).fold(f64::NEG_INFINITY, f64::max);
    assert!(end <= 175.0, "the first row runs into the picture: ends at {end}");
    let second_end = lines.iter().filter(|l| (682.0..694.0).contains(&l.rect[1])).map(|l| l.rect[2]).fold(f64::NEG_INFINITY, f64::max);
    assert!(second_end > 200.0, "the row under it has the paragraph's whole width: ends at {second_end}");
}

/// A row ending 25 pt short of the edge, before a 20 pt word: the word would just have fitted,
/// but a composer evening out the rows wrapped it. Within half an em more than the word and its
/// space, it is a wrap; with more room left, the row ends a line.
#[test]
fn a_word_that_would_just_have_fitted_was_wrapped_by_the_composer() {
    let doc = page(&rows(&["aaaa bbbb cccc dddd eeee ff", "ffff gggg hhhh iiii jjjj kkkk ll", "mmmm nnnn"]));
    assert!(!text::text_blocks(&doc, 0).unwrap()[0].reflow_text.contains('\n'));
    let doc = page(&rows(&["aaaa bbbb cccc dddd ee", "ffff gggg hhhh iiii jjjj kkkk ll", "mmmm nnnn"]));
    assert!(text::text_blocks(&doc, 0).unwrap()[0].reflow_text.contains("ee\nffff"));
}

/// Four lines of verse, as wide as one another: the next line's first word never fits after a
/// line, yet each opens with a capital, so each ends a line. Lines going on in lower case are a
/// paragraph's wraps as before, and so is a row that opens a list item only when a plain wrap.
#[test]
fn lines_of_verse_stay_lines() {
    let verse = ["Aaaa bbbb cccc dddd,", "Eeee ffff gggg hhhh.", "Iiii jjjj kkkk llll;", "Mmmm nnnn oooo pppp."];
    let block = &text::text_blocks(&page(&rows(&verse)), 0).unwrap()[0];
    assert_eq!(block.reflow_text.matches('\n').count(), 3, "{:?}", block.reflow_text);
    let prose = ["Aaaa bbbb cccc dddd,", "eeee ffff gggg hhhh.", "iiii jjjj kkkk llll;", "mmmm nnnn oooo pppp."];
    assert!(!text::text_blocks(&page(&rows(&prose)), 0).unwrap()[0].reflow_text.contains('\n'));
}

/// A numbered entry under a row that a picture beside it shortened is the next entry, not the
/// row's wrap.
#[test]
fn a_numbered_entry_beside_a_picture_stays_on_its_row() {
    let text = rows(&["aaaa bbbb cccc dddd", "4.2. ffff gggg hhhh iiii jjjj kkk", "llll mmmm nnnn oooo pppp qqqq"]);
    let doc = page(&format!("{text}\n0.5 g 175 690 60 30 re f"));
    assert!(text::text_blocks(&doc, 0).unwrap()[0].reflow_text.contains("dddd\n4.2."));
}
