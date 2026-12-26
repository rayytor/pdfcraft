//! A line end typed in the middle of a paragraph (Dokuman) makes a paragraph that is set apart
//! from the one it was split from as the page sets its paragraphs apart.
use std::sync::Arc;

use pdfcraft_cos::Document;

use super::*;

fn page(content: &str) -> Document {
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman /Encoding /WinAnsiEncoding >>".into(),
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

/// Three paragraphs 12 pt apart in leading with a gap of 12 pt between them; the middle one has
/// an indented first row (18 pt) and three rows.
const CONTENT: &str = "BT /F1 10 Tf 12 TL 72 700 Td (The first paragraph is a single row of words.) Tj ET \
BT /F1 10 Tf 12 TL 90 676 Td (The quick brown fox jumps over the lazy dog while the sun sets slowly behind the hills, and then) Tj -18 -12 Td (everybody goes home for a warm dinner with the family, and the dog sleeps by the old stove all night) Tj T* (Third row ends it.) Tj ET \
BT /F1 10 Tf 12 TL 72 628 Td (The last paragraph is a single row of words.) Tj ET";

#[test]
fn a_split_paragraph_gets_the_gap_and_the_first_rows_indent() {
    for push_below in [false, true] {
        let mut doc = page(CONTENT);
        let blocks = text_blocks(&doc, 0).unwrap();
        let old_bottom = text_lines(&doc, 0).unwrap()[blocks[1].rows.last().unwrap()[0]].baseline()[1];
        assert_eq!(blocks.len(), 3, "{:?}", blocks.iter().map(|b| &b.editor_text).collect::<Vec<_>>());
        let text = blocks[1].reflow_text.clone();
        let (one, two) = text.split_at(text.find(" while").unwrap());
        let split = format!("{one}\n{}", two.trim_start());
        let style = BlockStyle { paragraphs: true, push_below, ..Default::default() };
        rewrite_block(&mut doc, 0, 1, Some(&split), &style).unwrap();
        let lines = text_lines(&doc, 0).unwrap();
        let blocks = text_blocks(&doc, 0).unwrap();
        let rows: Vec<String> = blocks.iter().map(|b| b.reflow_text.clone()).collect();
        assert_eq!(blocks.len(), 4, "{rows:?}");
        let base = |b: &TextBlock, row: usize| lines[b.rows[row][0]].baseline()[1];
        let left = |b: &TextBlock, row: usize| lines[b.rows[row][0]].rect[0];
        // 12 pt of leading and 12 pt of gap, as between the page's paragraphs.
        let first_gap = base(&blocks[0], 0) - base(&blocks[1], 0);
        let split_gap = base(&blocks[1], blocks[1].rows.len() - 1) - base(&blocks[2], 0);
        assert!((first_gap - 24.0).abs() < 0.1 && (split_gap - 24.0).abs() < 0.5, "gaps {first_gap} and {split_gap} ({push_below})");
        assert!((left(&blocks[1], 0) - 90.0).abs() < 0.1, "first paragraph starts at {}", left(&blocks[1], 0));
        assert!((left(&blocks[2], 0) - 90.0).abs() < 0.5, "second paragraph starts at {} ({push_below})", left(&blocks[2], 0));
        // The rows after the first start at the margin.
        assert!((left(&blocks[2], 1) - 72.0).abs() < 0.5, "its next row starts at {}", left(&blocks[2], 1));
        // What lies under is moved by what was added when asked to.
        let grown = old_bottom - base(&blocks[2], blocks[2].rows.len() - 1);
        let last = base(&blocks[3], 0);
        assert!(
            (last - if push_below { 628.0 - grown } else { 628.0 }).abs() < 1.0,
            "the last paragraph is at {last}, the one above grew by {grown}"
        );
        assert!(grown >= 11.9, "the paragraph grew by {grown}");
    }
}

/// A single row whose text object's leading was set by the `TD` that moved to it, to the gap
/// between paragraphs (pdfTeX), is no paragraph with the indented row that follows: taking away
/// what stood between two such paragraphs used to make them one, and the edit of the first lost
/// the second.
#[test]
fn a_single_row_and_the_indented_paragraph_after_it_stay_two_paragraphs() {
    let doc = page(
        "BT /F1 10 Tf 90 724 Td 0 -24 TD (A single row paragraph, with an indent.) Tj 0 -24 TD \
         (The quick brown fox jumps over the lazy dog while the sun sets slowly behind the hills, and then) Tj -18 -12 TD \
         (everybody goes home for a warm dinner with the family, and the dog sleeps by the old stove all night) Tj T* \
         (Third row ends it.) Tj ET",
    );
    let blocks = text_blocks(&doc, 0).unwrap();
    let rows: Vec<&str> = blocks.iter().map(|b| b.reflow_text.as_str()).collect();
    assert_eq!(blocks.len(), 2, "{rows:?}");
}

/// What is joined onto, or typed on into, a row that stands alone among paragraphs of several
/// rows goes on to the right edge of their column, and its next rows start at the column's left
/// edge, not at the row's own indent: in both ways a paragraph may be written.
#[test]
fn a_row_among_paragraphs_grows_to_their_column() {
    let long = "The quick brown fox jumps over the lazy dog while the sun sets slowly behind the hills, and then \
                everybody goes home for a warm dinner with the family, and the dog sleeps by the old stove all night, \
                and nobody minds at all.";
    for styled in [false, true] {
        let mut doc = page(
            "BT /F1 10 Tf 12 TL 72 724 Td \
             (The quick brown fox jumps over the lazy dog while the sun sets slowly behind the hills, and then) Tj T* \
             (everybody goes home for a warm dinner with the family, and the dog sleeps by the old stove all night) Tj T* \
             (and nobody minds at all, which is why it is so quiet in the house after eight o'clock sharp.) Tj ET \
             BT /F1 10 Tf 90 676 Td (A short indented row.) Tj ET",
        );
        let blocks = text_blocks(&doc, 0).unwrap();
        assert_eq!(blocks.len(), 2, "{:?}", blocks.iter().map(|b| &b.editor_text).collect::<Vec<_>>());
        let right = blocks[0].rect[2];
        let ranges = if styled { vec![RangeStyle { range: 0..3, bold: Some(true), ..Default::default() }] } else { Vec::new() };
        rewrite_block(&mut doc, 0, 1, Some(long), &BlockStyle { ranges, ..Default::default() }).unwrap();
        let lines = text_lines(&doc, 0).unwrap();
        let blocks = text_blocks(&doc, 0).unwrap();
        assert_eq!(blocks.len(), 2, "{styled}");
        let rows = &blocks[1].rows;
        assert!(rows.len() >= 3, "{} rows ({styled})", rows.len());
        let left = |row: usize| rows[row].iter().map(|i| lines[*i].rect[0]).fold(f64::MAX, f64::min);
        let end = |row: usize| rows[row].iter().map(|i| lines[*i].rect[2]).fold(f64::MIN, f64::max);
        assert!((left(0) - 90.0).abs() < 0.5, "the first row starts at {} ({styled})", left(0));
        assert!((left(1) - 72.0).abs() < 0.5, "the next row starts at {} ({styled})", left(1));
        let widest = (0..rows.len()).map(end).fold(f64::MIN, f64::max);
        assert!(widest <= right + 0.5, "rows reach {widest}, the paragraphs above {right} ({styled})");
        assert!(widest > right - 40.0, "rows reach only {widest}, the paragraphs above {right} ({styled})");
    }
}

fn two_pages(first: &str, second: &str) -> Document {
    let stream = |c: &str| format!("<< /Length {} >>\nstream\n{c}\nendstream", c.len());
    let page = |contents: u32| {
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents {contents} 0 R /Resources << /Font << /F1 7 0 R >> >> >>")
    };
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".into(),
        page(5),
        page(6),
        stream(first),
        stream(second),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman /Encoding /WinAnsiEncoding >>".into(),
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

/// Moving text between pages works in bands across the page, so a page with two columns side by
/// side is left as it is: what the next page held was lost when it was pulled up.
#[test]
fn text_is_not_pulled_up_into_a_page_of_two_columns() {
    let rows = |x: u32, y: u32, words: &str| {
        let mut out = format!("BT /F1 10 Tf 12 TL {x} {y} Td ");
        for i in 0..6 {
            out.push_str(&format!("({words} number {i} of the column, with enough words in it) Tj T* "));
        }
        out + "ET "
    };
    let columns = format!("{}{}", rows(50, 700, "Left"), rows(320, 700, "Right"));
    let next = "BT /F1 10 Tf 12 TL 50 700 Td (The paragraph on the next page, with enough words to fill a row of it.) Tj T* (And a second row of that paragraph, which is just as long as the first.) Tj ET \
         BT /F1 10 Tf 50 100 Td (The last row of the next page, far down.) Tj ET";
    let mut doc = two_pages(&columns, next);
    assert!(!text::pull_from_next_page(&mut doc, 0).unwrap());
    assert_eq!(text_blocks(&doc, 1).unwrap().len(), 2);
    // The same page with one column takes the paragraph up, so it is the columns that stop it.
    let single = rows(50, 700, "Left");
    let mut doc = two_pages(&single, next);
    assert!(text::pull_from_next_page(&mut doc, 0).unwrap());
}

/// A one-row paragraph grown by a row pushes down a row of two columns under it, and what stands
/// under that row's right part (a signature block) with it: the two were pushed apart before, and
/// their lines ran into each other.
#[test]
fn what_stands_under_a_pushed_row_is_pushed_with_it() {
    let content = "BT /F1 10 Tf 12 TL 72 700 Td (Item.) Tj ET \
BT /F1 10 Tf 12 TL 72 676 Td [(February 25, 2023) -30000 (Warren E. Buffett)] TJ ET \
BT /F1 10 Tf 12 TL 372 654 Td (Chairman of the Board) Tj ET";
    let mut doc = page(content);
    let blocks = text_blocks(&doc, 0).unwrap();
    let baseline = |doc: &Document, word: &str| {
        let lines = text_lines(doc, 0).unwrap();
        lines.iter().find(|l| l.text.contains(word)).map(|l| l.baseline()[1]).unwrap()
    };
    let (warren, chairman) = (baseline(&doc, "Warren"), baseline(&doc, "Chairman"));
    let item = blocks.iter().position(|b| b.reflow_text == "Item.").unwrap();
    let style = BlockStyle { paragraphs: true, push_below: true, ..Default::default() };
    rewrite_block(&mut doc, 0, item, Some("Item.\nSecond."), &style).unwrap();
    let (moved_warren, moved_chairman) = (warren - baseline(&doc, "Warren"), chairman - baseline(&doc, "Chairman"));
    assert!(moved_warren > 11.0, "the row moved by {moved_warren}");
    assert!((moved_warren - moved_chairman).abs() < 0.1, "the row moved by {moved_warren}, what is under it by {moved_chairman}");
}

#[test]
fn a_line_end_typed_in_a_tight_list_makes_a_tight_row_and_pushes_the_items_below_by_it() {
    // A list's items are a row apart: there is no gap between paragraphs to follow, even once
    // the room for the new row is made (what lay a row farther then looked like a gap).
    let content = "BT /F1 10 Tf 12 TL 72 700 Td (1. One) Tj ET BT /F1 10 Tf 12 TL 72 688 Td (2. Two) Tj ET BT /F1 10 Tf 12 TL 72 676 Td (3. Three) Tj ET BT /F1 10 Tf 12 TL 72 664 Td (4. Four) Tj ET";
    let mut doc = page(content);
    let blocks = text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 4);
    let style = BlockStyle { paragraphs: true, push_below: true, list_item: true, ..Default::default() };
    rewrite_block(&mut doc, 0, 1, Some("2. Two\n3. X"), &style).unwrap();
    let lines = text_lines(&doc, 0).unwrap();
    let baseline = |word: &str| lines.iter().find(|l| l.text.contains(word)).map(|l| l.baseline()[1]).unwrap();
    // (The gap of the rows farther on, after the room is made, is none either.)
    let (two, x, three, four) = (baseline("Two"), baseline("X"), baseline("Three"), baseline("Four"));
    assert!((three - four - 12.0).abs() < 0.1, "Four is {} below Three", three - four);
    assert!((two - x - 12.0).abs() < 0.1, "the new row is {} below Two", two - x);
    assert!((x - three - 12.0).abs() < 0.1, "Three is {} below the new row", x - three);
}

/// A tight list whose bullets are set larger than its text: the box of each item reaches up into
/// the one above it, further than a neighbour's descenders do. A new item typed after the second
/// stood on the third, which had not moved (book `2e1f772b`, page 44), and the one after it moved
/// by a little more than a row.
#[test]
fn a_new_item_in_a_tight_list_of_larger_bullets_moves_the_item_under_it() {
    let item = |y: f64, text: &str| format!("BT /F1 15 Tf 72 {y} Td (\\225 ) Tj /F1 9 Tf ({text}) Tj ET ");
    let content = item(700.0, "One") + &item(688.0, "Two") + &item(676.0, "Three") + &item(664.0, "Four");
    let mut doc = page(&content);
    let texts = |doc: &Document| text_blocks(doc, 0).unwrap().iter().map(|b| b.reflow_text.clone()).collect::<Vec<_>>();
    let before = texts(&doc);
    assert_eq!(before.len(), 4, "{before:?}");
    let style = BlockStyle { paragraphs: true, push_below: true, list_item: true, ..Default::default() };
    rewrite_block(&mut doc, 0, 1, Some(&format!("{}\n\u{2022} New", before[1])), &style).unwrap();
    let baselines = |doc: &Document, words: &[&str]| -> Vec<f64> {
        let lines = text_lines(doc, 0).unwrap();
        words.iter().map(|w| lines.iter().find(|l| l.text.contains(w)).unwrap().baseline()[1]).collect()
    };
    let near = |a: Vec<f64>, b: &[f64]| assert!(a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.1), "{a:?} {b:?}");
    near(baselines(&doc, &["One", "Two", "New", "Three", "Four"]), &[700.0, 688.0, 676.0, 664.0, 652.0]);
    // Taken away again, it gives its row back.
    let new = texts(&doc).iter().position(|t| t.contains("New")).unwrap();
    rewrite_block(&mut doc, 0, new, Some(""), &BlockStyle { push_below: true, ..Default::default() }).unwrap();
    assert_eq!(texts(&doc), before);
    near(baselines(&doc, &["One", "Two", "Three", "Four"]), &[700.0, 688.0, 676.0, 664.0]);
}

/// The rows of a page's paragraphs are 14 points apart (`TL`) and its paragraphs 24. A line end
/// typed after a one-row paragraph sets the new one 24 below it, as the others are, not as much
/// nearer as 14 is more than 1.2 times the size of the letters.
#[test]
fn a_paragraph_typed_after_a_lone_row_is_as_far_below_as_the_pages_paragraphs() {
    let content = "BT /F1 9 Tf 14 TL 72 700 Td (The first paragraph of the page has two rows,) Tj T* (and this is the second one.) Tj ET \
                   BT /F1 9 Tf 14 TL 72 662 Td (A lone row of a paragraph is here.) Tj ET BT /F1 9 Tf 14 TL 72 638 Td (The next paragraph.) Tj ET";
    let mut doc = page(content);
    assert_eq!(text_blocks(&doc, 0).unwrap().len(), 3);
    let style = BlockStyle { paragraphs: true, push_below: true, ..Default::default() };
    rewrite_block(&mut doc, 0, 1, Some("A lone row of a paragraph is here.\nTyped"), &style).unwrap();
    let lines = text_lines(&doc, 0).unwrap();
    let baseline = |word: &str| lines.iter().find(|l| l.text.contains(word)).unwrap().baseline()[1];
    assert!((baseline("Typed") - 638.0).abs() < 0.1, "{}", baseline("Typed"));
    assert!((baseline("next") - 614.0).abs() < 0.1, "{}", baseline("next"));
}

/// A `TJ` that jumps forward and back along its line (a link's words, drawn by operators of their
/// own, go between its words) reads in the order the words stand on the page, not the order they
/// were drawn in: "(see [CACHING])." and not "(see ).[CACHING]".
#[test]
fn a_tj_that_jumps_back_reads_in_page_order_with_the_runs_between_its_parts() {
    let content = "BT /F1 10 Tf 1 0 0 1 50 700 Tm [(Note it \\(see ) -5220 (\\).) 5800 ([)] TJ ET \
         BT /F1 10 Tf 1 0 0 1 101.93 700 Tm (CACHING) Tj ET \
         BT /F1 10 Tf 1 0 0 1 147.5 700 Tm (]) Tj ET";
    let doc = page(content);
    let blocks = text_blocks(&doc, 0).unwrap();
    let texts: Vec<&str> = blocks.iter().map(|b| b.editor_text.as_str()).collect();
    assert_eq!(texts, ["Note it (see [CACHING])."]);
}

/// A page whose paragraphs touch (no gap, only the first row's indent, as a two-column paper
/// sets them) gives a paragraph split by a line end no gap either, though a paragraph farther
/// down is set apart.
#[test]
fn a_split_paragraph_on_a_page_without_gaps_gets_none() {
    let mut doc = page(
        "BT /F1 10 Tf 12 TL 90 724 Td (The quick brown fox jumps over the lazy dog while the sun sets slowly behind the hills, and then) Tj -18 -12 Td \
         (everybody goes home for a warm dinner with the family, and the dog sleeps by the old stove all night) Tj T* (Third row ends it.) Tj ET \
         BT /F1 10 Tf 12 TL 90 688 Td (A second paragraph begins with an indent, as the first one did, and goes on until it must) Tj -18 -12 Td \
         (break into another row, and then another one, so that it has a few rows of its own to be split in two) Tj T* (Its last row.) Tj ET \
         BT /F1 10 Tf 12 TL 72 628 Td (A third paragraph, set apart from the second by a gap of twelve points.) Tj ET",
    );
    let blocks = text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 3, "{:?}", blocks.iter().map(|b| &b.editor_text).collect::<Vec<_>>());
    let text = blocks[1].reflow_text.clone();
    let (one, two) = text.split_at(text.find(" break").unwrap());
    let split = format!("{one}\n{}", two.trim_start());
    let style = BlockStyle { paragraphs: true, ..Default::default() };
    rewrite_block(&mut doc, 0, 1, Some(&split), &style).unwrap();
    let lines = text_lines(&doc, 0).unwrap();
    let blocks = text_blocks(&doc, 0).unwrap();
    let rows: Vec<String> = blocks.iter().map(|b| b.reflow_text.clone()).collect();
    assert_eq!(blocks.len(), 4, "{rows:?}");
    let base = |b: &TextBlock, row: usize| lines[b.rows[row][0]].baseline()[1];
    let step = base(&blocks[1], blocks[1].rows.len() - 1) - base(&blocks[2], 0);
    assert!((step - 12.0).abs() < 0.5, "the split paragraph starts {step} pt under the row above it, not 12");
}

/// A row that opens with an indent drawn as `TJ` skips of numbers only, inside a marked-content
/// span with the spaces as `/ActualText` (LaTeX listings), is moved with its paragraph: the skips
/// show nothing, and moving used to refuse them as "a selected text operation cannot be moved".
#[test]
fn a_row_indented_by_number_only_skips_moves_with_its_paragraph() {
    let mut doc = page(
        "BT /F1 10 Tf 12 TL 72 700 Td (Item.) Tj ET \
         BT /F1 10 Tf 12 TL 72 676 Td (5) Tj /Span << /ActualText (     ) >> BDC [-525] TJ [-525] TJ [-525] TJ EMC (primes[k] = false;) Tj ET",
    );
    let y = |doc: &Document| text_lines(doc, 0).unwrap().iter().find(|l| l.text.contains("primes")).map(|l| l.baseline()[1]).unwrap();
    let start = y(&doc);
    let blocks = text_blocks(&doc, 0).unwrap();
    let below = blocks.iter().position(|b| b.reflow_text.contains("primes")).unwrap();
    text::translate_blocks(&mut doc, 0, &[below], [0.0, -12.0]).unwrap();
    assert!((start - y(&doc) - 12.0).abs() < 0.1, "moved by {}", start - y(&doc));
}

/// A numbered listing is as wide as the column it stands in, not as its longest line: a letter
/// typed at the end of that line does not wrap it (the caption under it shows the column).
#[test]
fn a_letter_typed_at_the_end_of_a_listings_longest_line_does_not_wrap() {
    let mut doc = page(
        "BT /F1 10 Tf 1 0 0 1 72 712 Tm (2) Tj 1 0 0 1 82 712 Tm (if \\(!primes[i]\\)) Tj 1 0 0 1 72 700 Tm (3) Tj 1 0 0 1 90 700 Tm (continue;) Tj \
         1 0 0 1 72 688 Tm (4) Tj 1 0 0 1 82 688 Tm (for \\(var k = i + i; i < 100; k += i\\)) Tj \
         1 0 0 1 72 676 Tm (5) Tj 1 0 0 1 90 676 Tm (primes[k] = false;) Tj 1 0 0 1 72 664 Tm (6) Tj 1 0 0 1 82 664 Tm (}) Tj ET \
         BT /F1 10 Tf 12 TL 72 630 Td (Figure 1. Sample program: sieve of Eratosthenes. primes is initialized to an array of) Tj T* \
         (100 false values on entry to this code snippet, which is the caption of the listing above it.) Tj ET",
    );
    let blocks = text_blocks(&doc, 0).unwrap();
    let listing = blocks.iter().position(|b| b.reflow_text.contains("primes[k]")).unwrap();
    let rows = blocks[listing].rows.len();
    let text = blocks[listing].editor_text.replacen("k += i)", "k += i)XY", 1);
    rewrite_block(&mut doc, 0, listing, Some(&text), &BlockStyle { push_below: true, ..Default::default() }).unwrap();
    let blocks = text_blocks(&doc, 0).unwrap();
    let after = blocks.iter().position(|b| b.reflow_text.contains("primes[k]")).unwrap();
    assert_eq!(blocks[after].rows.len(), rows, "{:?}", blocks[after].reflow_text);
    assert!(blocks[after].reflow_text.contains("k += i)XY\n5"), "{:?}", blocks[after].reflow_text);
}

/// A paragraph joined onto the heading above it (Backspace at its start) wraps over the body's width,
/// not the narrow right edge of the larger title over the heading: its rows overprinted the next
/// paragraph.
#[test]
fn a_paragraph_joined_onto_a_heading_wraps_over_the_bodys_width() {
    let mut doc = page(
        "BT /F1 18 Tf 72 790 Td (Title) Tj 0 -22 Td (Second row) Tj ET \
         BT /F1 14 Tf 72 690 Td (Abstract) Tj ET \
         BT /F1 10 Tf 12 TL 72 660 Td (The quick brown fox jumps over the lazy dog while the sun sets slowly behind the hills, and then) Tj T* \
         (everybody goes home for a warm dinner with the family, and the dog sleeps by the old stove all night) Tj ET \
         BT /F1 10 Tf 12 TL 72 620 Td (The next paragraph follows, with its own words to fill a row so that it counts as a paragraph, and) Tj T* \
         (a second row of words to end it, which makes two rows in all.) Tj ET",
    );
    let blocks = text_blocks(&doc, 0).unwrap();
    let texts: Vec<&str> = blocks.iter().map(|b| b.editor_text.as_str()).collect();
    let heading = blocks.iter().position(|b| b.editor_text.trim() == "Abstract").unwrap_or_else(|| panic!("{texts:?}"));
    let body = blocks.iter().position(|b| b.editor_text.starts_with("The quick")).unwrap();
    let right = blocks[body].rect[2];
    let joined = format!("Abstract{}", blocks[body].editor_text);
    let style = BlockStyle { push_below: true, ..Default::default() };
    rewrite_block(&mut doc, 0, body, Some(""), &style).unwrap();
    rewrite_block(&mut doc, 0, heading, Some(&joined), &style).unwrap();
    let lines = text_lines(&doc, 0).unwrap();
    let blocks = text_blocks(&doc, 0).unwrap();
    let heading = blocks.iter().find(|b| b.editor_text.starts_with("Abstract")).unwrap();
    let widest = heading.lines.iter().map(|i| lines[*i].rect[2]).fold(0.0, f64::max);
    assert!(widest > right - 40.0, "the joined paragraph's rows end at {widest}, the body's at {right}");
    let next = blocks.iter().find(|b| b.editor_text.starts_with("The next")).unwrap();
    assert!(heading.rect[1] >= next.rect[3] - 0.5, "the joined rows ({:?}) overprint the next paragraph ({:?})", heading.rect, next.rect);
}

/// A line end typed at the end of a heading (Dokuman) makes a body paragraph: as far under the
/// heading as the page has its body text, starting where that text does (its first row's
/// indent), with the text below it moved down by the room made.
#[test]
fn a_line_end_at_the_end_of_a_heading_makes_a_body_paragraph() {
    let content = "BT /F1 10 Tf 12 TL 72 700 Td (What We Do) Tj ET \
BT /F1 10 Tf 12 TL 90 676 Td (The quick brown fox jumps over the lazy dog while the sun sets slowly behind the hills, and then) Tj -18 -12 Td (everybody goes home for a warm dinner with the family, and the dog sleeps by the old stove all night) Tj T* (Third row ends it.) Tj ET";
    let mut doc = page(content);
    let blocks = text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 2, "{:?}", blocks.iter().map(|b| &b.editor_text).collect::<Vec<_>>());
    let heading = blocks.iter().position(|b| b.reflow_text == "What We Do").unwrap();
    let body_top = |doc: &Document| {
        let lines = text_lines(doc, 0).unwrap();
        lines.iter().find(|l| l.text.contains("quick")).map(|l| (l.baseline()[1], l.rect[0])).unwrap()
    };
    let (body_before, _) = body_top(&doc);
    let next = NextBody { size: 10.0, pitch: 24.0, indent: 18.0, align: None };
    let style = BlockStyle { paragraphs: true, push_below: true, next_body: Some(next), ..Default::default() };
    rewrite_block(&mut doc, 0, heading, Some("What We Do\nNew body"), &style).unwrap();
    let lines = text_lines(&doc, 0).unwrap();
    let new = lines.iter().find(|l| l.text.contains("New body")).unwrap();
    let head = lines.iter().find(|l| l.text.contains("What We Do")).unwrap();
    assert!(
        (head.baseline()[1] - new.baseline()[1] - 24.0).abs() < 0.5,
        "the new row is {} under the heading",
        head.baseline()[1] - new.baseline()[1]
    );
    assert!((new.rect[0] - 90.0).abs() < 0.5, "the new row starts at {}", new.rect[0]);
    let (body_after, _) = body_top(&doc);
    assert!((body_before - body_after - 24.0).abs() < 0.5, "the body moved down by {}", body_before - body_after);
}

/// Enter at the end of a paragraph, then a paragraph typed on the new row (two edits, as the
/// window sends them): the new paragraph is set apart and indented as the page's paragraphs are,
/// as one split in the middle is.
#[test]
fn a_paragraph_typed_after_enter_at_a_paragraphs_end_gets_the_gap_and_the_indent() {
    let mut doc = page(CONTENT);
    let blocks = text_blocks(&doc, 0).unwrap();
    let text = blocks[1].reflow_text.clone();
    let style = |rows_made| BlockStyle { paragraphs: true, push_below: true, rows_made, ..Default::default() };
    rewrite_block(&mut doc, 0, 1, Some(&format!("{text}\n")), &style(0)).unwrap();
    let typed = format!("{text}\nA new paragraph typed after the line end, long enough to wrap onto a second row of its own here.");
    rewrite_block(&mut doc, 0, 1, Some(&typed), &style(1)).unwrap();
    let lines = text_lines(&doc, 0).unwrap();
    let blocks = text_blocks(&doc, 0).unwrap();
    let rows: Vec<String> = blocks.iter().map(|b| b.reflow_text.clone()).collect();
    assert_eq!(blocks.len(), 4, "{rows:?}");
    let base = |b: &TextBlock, row: usize| lines[b.rows[row][0]].baseline()[1];
    let left = |b: &TextBlock, row: usize| lines[b.rows[row][0]].rect[0];
    let gap = base(&blocks[1], blocks[1].rows.len() - 1) - base(&blocks[2], 0);
    assert!((gap - 24.0).abs() < 0.5, "the new paragraph starts {gap} pt under the row above it, not 24: {rows:?}");
    assert!((left(&blocks[2], 0) - 90.0).abs() < 0.5, "it starts at {}, not indented to 90", left(&blocks[2], 0));
    assert!((left(&blocks[2], 1) - 72.0).abs() < 0.5, "its next row starts at {}", left(&blocks[2], 1));
}

/// A link's words drawn by an operator of their own long after the row they stand in (after the
/// next paragraph: a page that draws its links last, in their colour) read where they stand, in
/// the gap the row leaves for them; the paragraph is one, and text typed in the link stays there.
/// The row was read as three pieces, two paragraphs and the link, and letters typed after its
/// "(" went on a row of their own (RFC 9110, page 2).
#[test]
fn a_link_drawn_after_the_paragraph_reads_in_the_gap_its_row_leaves() {
    // Times 10 pt: "Documents (" is 51.38 wide and "https://x.org" 48.62.
    let mut doc = page(
        "BT /F1 10 Tf 12 TL 72 700 Td (This paragraph has a link in its second row, drawn by an operator of its own) Tj \
         T* (Documents \\() Tj 100 0 Td (\\) in effect on the date of publication.) Tj -100 -12 Td (And a third row after it.) Tj ET \
         BT /F1 10 Tf 72 640 Td (Another paragraph.) Tj ET \
         BT 0 0 1 rg /F1 10 Tf 123.38 688 Td (https://x.org) Tj ET",
    );
    let blocks = text_blocks(&doc, 0).unwrap();
    let texts: Vec<&str> = blocks.iter().map(|b| b.reflow_text.as_str()).collect();
    assert_eq!(blocks.len(), 2, "{texts:?}");
    assert!(texts[0].contains("Documents (https://x.org) in effect on the date"), "{texts:?}");
    let typed = blocks[0].reflow_text.replace("x.org", "xyz.org");
    let style = BlockStyle { push_below: true, ..Default::default() };
    rewrite_block(&mut doc, 0, 0, Some(&typed), &style).unwrap();
    let blocks = text_blocks(&doc, 0).unwrap();
    let texts: Vec<&str> = blocks.iter().map(|b| b.reflow_text.as_str()).collect();
    assert_eq!(blocks.len(), 2, "{texts:?}");
    assert!(texts[0].contains("Documents (https://xyz.org) in effect on the date"), "{texts:?}");
}

/// A page tagged as a court opinion is: a paragraph's rows in `/P` sequences, the hyphen of a
/// word split at a row's end in a `/HyphenSpan` of its own, and the structure tree saying that
/// they are all one paragraph.
fn tagged_page(content: &str) -> Document {
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 6 0 R /MarkInfo << /Marked true >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /StructParents 0 >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman /Encoding /WinAnsiEncoding >>".into(),
        "<< /Type /StructTreeRoot /K [7 0 R 8 0 R 9 0 R] /ParentTree << /Nums [0 [7 0 R 8 0 R 8 0 R 8 0 R 9 0 R]] >> >>".into(),
        "<< /Type /StructElem /S /H1 /P 6 0 R /Pg 3 0 R /K 0 >>".into(),
        "<< /Type /StructElem /S /P /P 6 0 R /Pg 3 0 R /K [1 2 3] >>".into(),
        "<< /Type /StructElem /S /P /P 6 0 R /Pg 3 0 R /K 4 >>".into(),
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

/// On a tagged page, a rewrite of a paragraph's last rows (a word in another colour in it: the
/// rewrite marks what it writes as a paragraph) is part of the tagged paragraph, and the paragraph
/// stays one with the rows the rewrite kept. It was read as two, cut at the hyphen of the last
/// row kept, and the window lost the caret after a letter typed in a paragraph of a court opinion
/// (`05` page 21).
#[test]
fn rows_rewritten_inside_a_tagged_paragraph_stay_one_paragraph_with_the_rows_kept() {
    let mut doc = tagged_page(
        "/P <</MCID 0>> BDC BT /F1 14 Tf 72 730 Td (A heading) Tj EMC /P <</MCID 1>> BDC /F1 10 Tf 12 TL 0 -30 Td \
         (The first row of a tagged paragraph has a word in ) Tj 1 0 0 rg (red) Tj 0 0 0 rg ( and goes on to the) Tj \
         T* (line's end, and the second row of it ends in a word split at the hyphen: in) Tj EMC /HyphenSpan <</MCID 2>> BDC (-) Tj EMC \
         /P <</MCID 3>> BDC T* (dependent of the next row, which goes on to the end of the) Tj T* (paragraph in its fourth and last row.) Tj EMC \
         /P <</MCID 4>> BDC 0 -30 Td (Another paragraph.) Tj EMC ET",
    );
    let blocks = text_blocks(&doc, 0).unwrap();
    let texts: Vec<&str> = blocks.iter().map(|b| b.reflow_text.as_str()).collect();
    assert_eq!(texts.len(), 3, "{texts:?}");
    let typed = blocks[1].reflow_text.replace("fourth and last row.", "fourth and very last row.");
    rewrite_block(&mut doc, 0, 1, Some(&typed), &BlockStyle::default()).unwrap();
    let blocks = text_blocks(&doc, 0).unwrap();
    let texts: Vec<&str> = blocks.iter().map(|b| b.reflow_text.as_str()).collect();
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert_eq!(texts[1], typed);
}

/// A larger row ("Host:") over a lone row, over a paragraph, all in one text object as a lesson
/// book draws its panel: the lone row is told from the heading by the step to the paragraph under
/// it. A rewrite of the paragraph's last row marks the paragraph, and the heading and the lone
/// row stay two paragraphs. They read as one, every paragraph under them moved up one number,
/// and the window's next edit (Ctrl+B on the typed row) rewrote the exercise under the panel
/// with the panel's text.
#[test]
fn a_heading_over_a_lone_row_stays_apart_when_the_paragraph_under_them_is_rewritten() {
    let mut doc = page(
        "BT /F1 11 Tf 72 700 Td (Host:) Tj /F1 10 Tf 0 -19.6 Td (Hey everyone, welcome back to the show.) Tj 12 TL 0 -16.25 Td \
         (You won't believe what happened this morning: I spilled a ) Tj 1 0 0 rg (cup) Tj 0 0 0 rg ( of coffee) Tj \
         T* (all over the canteen floor and had to clean it up quickly before) Tj T* (the first lesson started.) Tj ET",
    );
    let before: Vec<String> = text_blocks(&doc, 0).unwrap().iter().map(|b| b.reflow_text.clone()).collect();
    assert_eq!(before.len(), 3, "{before:?}");
    let typed = before[2].replace("lesson started.", "lesson started xy.");
    rewrite_block(&mut doc, 0, 2, Some(&typed), &BlockStyle::default()).unwrap();
    let after: Vec<String> = text_blocks(&doc, 0).unwrap().iter().map(|b| b.reflow_text.clone()).collect();
    assert_eq!(after, [before[0].clone(), before[1].clone(), typed]);
}

/// The edge the rest of a page's text sits on is the same every time the page is read, when two
/// edges are as common as each other: the leftmost. Which one came out followed the order of a
/// hash map, which differs from run to run, and with it whether a title just right of the other
/// edge read as centred (the "IRREGULAR VERBS LIST" of a lesson book) and was kept centred.
#[test]
fn a_title_reads_the_same_each_time_beside_two_edges_as_common_as_each_other() {
    let doc = page(
        "BT /F1 12 Tf 268 700 Td (Centred title) Tj ET \
         BT /F1 10 Tf 12 TL 72 600 Td (left one) Tj T* (left two) Tj T* (left three) Tj ET \
         BT /F1 10 Tf 12 TL 271 560 Td (right one) Tj T* (right two) Tj T* (right three) Tj ET",
    );
    let title = text_blocks(&doc, 0).unwrap().iter().position(|b| b.text == "Centred title").unwrap();
    let first = block_alignment(&doc, 0, title).unwrap();
    for _ in 0..40 {
        assert_eq!(block_alignment(&doc, 0, title).unwrap(), first);
    }
}

/// On a tagged page whose paragraph's text object opens in the heading's sequence and closes it
/// after `BT` (`BT 72 700 Td EMC /P <</MCID 1>> BDC …`), a word deleted in a paragraph's first row
/// rewrites that row alone. Written before the `BT`, the row was in the heading's sequence and
/// read apart from the row kept under it: the paragraph fell in two, and the window's next edit
/// of it wrote its second row twice (test file 16, page 5).
#[test]
fn a_first_row_rewritten_in_a_text_object_the_heading_opened_stays_with_its_paragraph() {
    let mut doc = tagged_page(
        "/P <</MCID 0>> BDC BT /F1 14 Tf 72 730 Td (A heading) Tj ET BT 72 700 Td EMC /P <</MCID 1>> BDC /F1 10 Tf 12 TL \
         (The first row of the paragraph has an extra word in it and goes on to the) Tj \
         T* (second row, which is long enough that it never fits after the first.) Tj EMC \
         /P <</MCID 4>> BDC 0 -30 Td (Another paragraph.) Tj EMC ET",
    );
    let blocks = text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 3, "{:?}", blocks.iter().map(|b| &b.reflow_text).collect::<Vec<_>>());
    let typed = blocks[1].reflow_text.replace("an extra word in it", "a word in it");
    rewrite_block(&mut doc, 0, 1, Some(&typed), &BlockStyle::default()).unwrap();
    let blocks = text_blocks(&doc, 0).unwrap();
    let texts: Vec<&str> = blocks.iter().map(|b| b.reflow_text.as_str()).collect();
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert_eq!(texts[1], typed);
}

/// A numbered item of a tagged lesson book: the number in a text object of its own, its two rows in
/// the next one, each in a `/P` sequence that opens after the `BT`. The number changed (an item
/// was made above it) rewrites the first row alone. Written before that `BT`, the row stood
/// outside the item's sequences and read apart from the row kept under it: the item fell in two,
/// and the window's next edit wrote the item after it over the second row (book `d6dd5587`, page
/// 168: a sentence lost and two items doubled).
#[test]
fn an_items_number_changed_keeps_its_rows_tagged_after_their_bt_together() {
    let mut doc = tagged_page(
        "BT /F1 10 Tf 12 TL 82 730 Td /P <</MCID 0>> BDC (The item above.) Tj EMC ET \
         /P <</MCID 1>> BDC BT 1 0 0 rg 12 TL 72 700 Td (4. ) Tj 0 0 0 rg ET EMC \
         BT 12 TL 82 700 Td /P <</MCID 2>> BDC (The first row of the item goes on as far as the edge of the column of) Tj EMC \
         /P <</MCID 3>> BDC T* (the page, and its second row ends it.) Tj EMC ET \
         BT 12 TL 72 670 Td /P <</MCID 4>> BDC (5. The item after it.) Tj EMC ET",
    );
    let before = text_blocks(&doc, 0).unwrap();
    assert_eq!(before.len(), 3, "{:?}", before.iter().map(|b| &b.reflow_text).collect::<Vec<_>>());
    let typed = before[1].reflow_text.replacen("4.", "5.", 1);
    let style = BlockStyle { push_below: true, list_item: true, ..Default::default() };
    rewrite_block(&mut doc, 0, 1, Some(&typed), &style).unwrap();
    let after = text_blocks(&doc, 0).unwrap();
    let texts: Vec<&str> = after.iter().map(|b| b.reflow_text.as_str()).collect();
    assert_eq!(texts, [before[0].reflow_text.as_str(), typed.as_str(), before[2].reflow_text.as_str()]);
    assert_eq!(after[1].rows.len(), 2);
}

/// Bold on a paragraph's first two rows rewrites those rows alone, before the `BT` of the text
/// object the paragraph shares with a line after it. The `/P` marker the rewrite put around the
/// paragraph opened after that `BT`, so it held the rows kept as they were and not the rewritten
/// ones, and the paragraph read as two: Dokuman's next edit of it (a colour) wrote the kept rows
/// a second time (a panel in a lesson book, page 90 of `1a87adf5`).
#[test]
fn rows_made_bold_stay_one_paragraph_with_the_rows_kept_after_them() {
    let mut doc = page(
        "BT /F1 10 Tf 12 TL 72 700 Td (The first row of a panel paragraph is short:) Tj \
         T* (its line, and the second row of it is short too,) Tj \
         T* (but the third row of the same paragraph is very much longer than they are and) Tj \
         T* (paragraph, which ends here.) Tj /F1 8 Tf 150 -40 Td (A source line.) Tj ET",
    );
    let blocks = text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 2, "{:?}", blocks.iter().map(|b| &b.reflow_text).collect::<Vec<_>>());
    let text = blocks[0].reflow_text.clone();
    let two = text.find("short too,").unwrap() + "short too,".len();
    let ranges = vec![RangeStyle { range: 0..two, bold: Some(true), ..Default::default() }];
    rewrite_block(&mut doc, 0, 0, Some(&text), &BlockStyle { ranges, ..Default::default() }).unwrap();
    let blocks = text_blocks(&doc, 0).unwrap();
    let texts: Vec<&str> = blocks.iter().map(|b| b.reflow_text.as_str()).collect();
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert_eq!(blocks[0].rows.len(), 4, "{texts:?}");
}

/// A line end typed into a paragraph whose rows each end well short of its edge (a narrow table
/// cell: every row break is a break the reader keeps) splits it in two there, and only there: the
/// paragraph's other row breaks stay breaks inside the two. Every row became a paragraph of its
/// own, and Dokuman, which typed on into the paragraph by its number, wrote the rest of the cell a
/// second time over them.
#[test]
fn a_line_end_typed_in_a_cell_of_short_rows_splits_it_only_there() {
    let mut doc = page(
        "BT /F1 10 Tf 12 TL 200 700 Td (Practising,) Tj T* (producing, and) Tj T* (reconstructing) Tj T* (a text about) Tj T* \
         (two families) Tj T* (by comparing) Tj T* (their jobs.) Tj ET",
    );
    let blocks = text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "{:?}", blocks.iter().map(|b| &b.reflow_text).collect::<Vec<_>>());
    assert_eq!(blocks[0].reflow_text.matches('\n').count(), 6, "{:?}", blocks[0].reflow_text);
    let text = blocks[0].reflow_text.replace("a text about", "a text aboutxyz\n");
    let style = BlockStyle { paragraphs: true, list_item: true, push_below: true, ..Default::default() };
    rewrite_block(&mut doc, 0, 0, Some(&text), &style).unwrap();
    let texts: Vec<String> = text_blocks(&doc, 0).unwrap().iter().map(|b| b.editor_text.trim().to_owned()).collect();
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(texts[0].starts_with("Practising,") && texts[0].ends_with("aboutxyz"), "{texts:?}");
    assert!(texts[1].starts_with("two families") && texts[1].ends_with("their jobs."), "{texts:?}");
}

/// A paragraph of two rows, its first indented, keeps its second row when only its first is
/// rewritten (a word changed in it): the rewritten row stands in a marked paragraph of its own,
/// and the right edge it reaches was looked for only among the rows of that marked paragraph,
/// found nowhere, so the two rows read as two paragraphs (641b8d6a page 5, the first paragraph
/// under the title).
#[test]
fn a_rewritten_indented_first_row_stays_with_the_row_under_it() {
    let row = |x: u32, y: u32, text: &str| format!("BT /F1 10 Tf 1 0 0 1 {x} {y} Tm ({text}) Tj ET");
    let full = "The rows of this paragraph run all the way to the right edge of a page";
    assert_eq!(full.len(), 70);
    let content = [
        row(90, 700, "Hey, quick brown fox! The first duty is to keep the old house whole"),
        row(72, 686, "and to mend its roof in time."),
        row(72, 660, full),
        row(72, 646, full),
        row(72, 632, full),
        row(72, 618, "Its last row."),
    ]
    .join(" ");
    let mut doc = courier_page(&content);
    let blocks = text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 2, "{:?}", blocks.iter().map(|b| &b.editor_text).collect::<Vec<_>>());
    let text = blocks[0].reflow_text.replace("quick", "quack");
    rewrite_block(&mut doc, 0, 0, Some(&text), &BlockStyle { push_below: true, ..Default::default() }).unwrap();
    let texts: Vec<String> = text_blocks(&doc, 0).unwrap().iter().map(|b| b.editor_text.clone()).collect();
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(texts[0].contains("quack") && texts[0].contains("mend its roof"), "{texts:?}");
}

/// [`page`] with Courier, whose letters are all 6 points wide at 10 points.
fn courier_page(content: &str) -> Document {
    let mut doc = page(content);
    let mut font = pdfcraft_cos::Dict::new();
    font.set(b"Type".to_vec(), Object::name("Font"));
    font.set(b"Subtype".to_vec(), Object::name("Type1"));
    font.set(b"BaseFont".to_vec(), Object::name("Courier"));
    font.set(b"Encoding".to_vec(), Object::name("WinAnsiEncoding"));
    doc.set(pdfcraft_cos::ObjRef::new(5, 0), Object::Dict(font));
    doc
}
