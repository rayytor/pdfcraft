//! A paragraph that grows pushes the text below it down, but not the page number at the foot of
//! the page: a book's page number stood one row lower than on every other page, away from its
//! ornament, after a sentence was typed into the column above it.

use super::*;

/// Three pages, each with a paragraph and its page number at (150, 640), just under the text; the middle page's
/// paragraph is followed by a second paragraph, and each number has a short rule above it.
fn book() -> Document {
    book_with("")
}

/// [`book`] with `word` written before each page number ("Page 2").
fn book_with(word: &str) -> Document {
    book_numbered(word, [1, 2, 3])
}

/// [`book_with`], its three pages numbered `numbers`.
fn book_numbered(word: &str, numbers: [usize; 3]) -> Document {
    let page = |n: usize, body: &str| {
        format!("BT /T1 10 Tf 1 0 0 1 72 700 Tm ({body}) Tj ET BT /T1 10 Tf 1 0 0 1 150 640 Tm ({word}{n}) Tj ET 145 655 m 165 655 l S")
    };
    let [one, two, three] = numbers;
    book_of([
        page(one, "The first page."),
        format!(
            "BT /T1 10 Tf 1 0 0 1 72 700 Tm (aaaa bbbb cccc dddd eeee ffff gggg hhhh) Tj 1 0 0 1 72 688 Tm (iiii jjjj kkkk) Tj \
             1 0 0 1 72 664 Tm (A paragraph below it.) Tj ET {}",
            page(two, "")
        ),
        page(three, "The last page."),
    ])
}

/// Three pages with these contents, in the font `/T1`.
fn book_of(contents: [String; 3]) -> Document {
    let widths = vec!["500"; 91].join(" ");
    let mut objs: Vec<String> = vec!["<< /Type /Catalog /Pages 2 0 R >>".into(), "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>".into()];
    for i in 0..3 {
        objs.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents {} 0 R /Resources << /Font << /T1 9 0 R >> >> >>", 6 + i));
    }
    for c in &contents {
        objs.push(format!("<< /Length {} >>\nstream\n{c}\nendstream", c.len()));
    }
    objs.push(format!(
        "<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+Times /FirstChar 32 /LastChar 122 /Widths [{widths}] /Encoding /WinAnsiEncoding >>"
    ));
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

#[test]
fn a_growing_paragraph_moves_the_text_below_but_not_the_page_number() {
    let mut doc = book();
    let blocks = text::text_blocks(&doc, 1).unwrap();
    let index = blocks.iter().position(|b| b.editor_text.starts_with("aaaa")).expect("the paragraph");
    let draft = blocks[index].editor_text.replacen("cccc", "cccc xxxx yyyy zzzz qqqq", 1);
    text::rewrite_block(&mut doc, 1, index, Some(&draft), &text::BlockStyle { push_below: true, ..Default::default() }).unwrap();
    let doc = reopen(&doc);
    let lines = text::text_lines(&doc, 1).unwrap();
    let below = lines.iter().find(|l| l.text.contains("below it")).expect("the paragraph below");
    assert!((below.baseline()[1] - 652.0).abs() < 0.01, "{lines:?}");
    let number = lines.iter().find(|l| l.text.trim() == "2").expect("the page number");
    assert_eq!(number.baseline(), [150.0, 640.0], "{lines:?}");
    // The rule over the number stays with it.
    let stream = streams(&doc, 1).join("\n");
    assert!(stream.contains("145 655 m"), "{stream}");
}

/// Dokuman, a selection of text running from one page on to the next: the page number is told
/// apart from the page's own text, so the selection can pass over it.
#[test]
fn the_page_number_is_listed_as_the_pages_furniture() {
    let doc = book();
    let blocks = text::text_blocks(&doc, 1).unwrap();
    let furniture = text::page_furniture(&doc, 1).unwrap();
    let texts: Vec<&str> = furniture.iter().map(|i| blocks[*i].editor_text.trim()).collect();
    assert_eq!(texts, ["2"], "{blocks:?}");
}

/// An RFC's pages end in "Page 2", "Page 3": the number with a word before it is a footer too. It
/// was taken for the page's own text, moved down a row with the typing above it, and then pushed
/// on to the next page, which pushed its own text on in turn, 14 pages long.
#[test]
fn a_page_number_with_a_word_before_it_is_furniture_too() {
    let mut doc = book_with("Page ");
    let blocks = text::text_blocks(&doc, 1).unwrap();
    let furniture = text::page_furniture(&doc, 1).unwrap();
    let texts: Vec<&str> = furniture.iter().map(|i| blocks[*i].editor_text.trim()).collect();
    assert_eq!(texts, ["Page 2"], "{blocks:?}");
    let index = blocks.iter().position(|b| b.editor_text.starts_with("aaaa")).expect("the paragraph");
    let draft = blocks[index].editor_text.replacen("cccc", "cccc xxxx yyyy zzzz qqqq", 1);
    text::rewrite_block(&mut doc, 1, index, Some(&draft), &text::BlockStyle { push_below: true, ..Default::default() }).unwrap();
    let doc = reopen(&doc);
    let lines = text::text_lines(&doc, 1).unwrap();
    let number = lines.iter().find(|l| l.text.trim() == "Page 2").expect("the page number");
    assert_eq!(number.baseline(), [150.0, 640.0], "{lines:?}");
}

/// "2 / 3" and "3 / 3": the number of pages beside the page number does not make it the page's text.
#[test]
fn a_page_number_with_the_number_of_pages_is_furniture_too() {
    let contents =
        |n: usize| format!("BT /T1 10 Tf 1 0 0 1 72 700 Tm (Text {n}{n}7 here.) Tj ET BT /T1 10 Tf 1 0 0 1 150 40 Tm (Page {n} / 3) Tj ET");
    let doc = book_of([contents(1), contents(2), contents(3)]);
    let blocks = text::text_blocks(&doc, 1).unwrap();
    let texts: Vec<&str> = text::page_furniture(&doc, 1).unwrap().iter().map(|i| blocks[*i].editor_text.trim()).collect();
    assert_eq!(texts, ["Page 2 / 3"], "{blocks:?}");
}

/// A header and footer put on one page only repeat on no page around it, and are none of its text.
#[test]
fn a_header_put_on_a_single_page_is_its_furniture() {
    let mut doc = book();
    let mut hf = HeaderFooter::default();
    hf.text[0] = "My header".into();
    hf.text[4] = "Page <<1>> / <<n>>".into();
    add_header_footer(&mut doc, &[1], &hf, false, &cx()).unwrap();
    let blocks = text::text_blocks(&doc, 1).unwrap();
    let texts: Vec<&str> = text::page_furniture(&doc, 1).unwrap().iter().map(|i| blocks[*i].editor_text.trim()).collect();
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert!(texts.contains(&"My header") && texts.contains(&"2") && texts.iter().any(|t| t.starts_with("Page ")), "{texts:?}");
}

/// A list typed over two pages ("Line 2" on one page, "Line 49" at the same place on the next):
/// the number does not count up with the pages, so the row is the page's own text. Taken for a
/// footer, the last row typed on a new document's second page was written over the row before.
#[test]
fn a_numbered_row_that_does_not_count_the_pages_is_no_furniture() {
    let doc = book_numbered("Line ", [2, 49, 96]);
    assert_eq!(text::page_furniture(&doc, 1).unwrap(), Vec::<usize>::new());
}

/// A panel that reaches down to the page number (a worked example's box at the foot of a lesson
/// book's page) moves down with the text in it: only a small ornament by the number stays. The
/// panel stayed, and the text moved down out of it and under its fill.
#[test]
fn a_panel_reaching_down_to_the_page_number_moves_with_its_text() {
    let page = |n: usize, body: &str| format!("BT /T1 10 Tf 1 0 0 1 72 700 Tm ({body}) Tj ET BT /T1 10 Tf 1 0 0 1 150 560 Tm ({n}) Tj ET");
    let mut doc = book_of([
        page(1, "The first page."),
        format!(
            "BT /T1 10 Tf 1 0 0 1 72 700 Tm (aaaa bbbb cccc dddd eeee ffff gggg hhhh) Tj 1 0 0 1 72 688 Tm (iiii jjjj kkkk) Tj ET \
             q 0.9 g 60 575 400 95 re f Q BT /T1 10 Tf 1 0 0 1 72 650 Tm (Inside the panel.) Tj ET {}",
            page(2, "")
        ),
        page(3, "The last page."),
    ]);
    let blocks = text::text_blocks(&doc, 1).unwrap();
    let index = blocks.iter().position(|b| b.editor_text.starts_with("aaaa")).expect("the paragraph");
    let draft = blocks[index].editor_text.replacen("cccc", "cccc xxxx yyyy zzzz qqqq", 1);
    text::rewrite_block(&mut doc, 1, index, Some(&draft), &text::BlockStyle { push_below: true, ..Default::default() }).unwrap();
    let doc = reopen(&doc);
    let lines = text::text_lines(&doc, 1).unwrap();
    let inside = lines.iter().find(|l| l.text.contains("Inside")).expect("the panel's text");
    let moved = 650.0 - inside.baseline()[1];
    assert!(moved > 5.0, "the panel's text moved down: {lines:?}");
    let number = lines.iter().find(|l| l.text.trim() == "2").expect("the page number");
    assert_eq!(number.baseline(), [150.0, 560.0], "{lines:?}");
    let panel = text::page_drawings(&doc, 1).unwrap().into_iter().map(|d| d.rect).find(|r| r[2] - r[0] > 300.0).expect("the panel");
    assert!((panel[1] - (575.0 - moved)).abs() < 0.01 && (panel[3] - (670.0 - moved)).abs() < 0.01, "the panel moved as far: {panel:?}");
}

/// Enter pressed again and again at the end of a paragraph near the foot of the page, each a step
/// of its own (Dokuman): the paragraph below goes on moving down by a row each time, past the
/// page number and under it (it overflows the page until it is moved on to the next), and the
/// page number stays where it is. Text under the page number made it the page's text, and it
/// moved down with what was above it; once that text lay under its top, it moved no more, and
/// what came down after it was printed over it.
#[test]
fn text_pushed_under_the_page_number_moves_on_with_each_row_and_the_number_stays() {
    let mut doc = book();
    let find = |doc: &Document, start: &str| {
        let blocks = text::text_blocks(doc, 1).unwrap();
        let i = blocks.iter().position(|b| b.editor_text.starts_with(start)).expect(start);
        (i, blocks[i].reflow_text.clone())
    };
    let baseline = |doc: &Document, part: &str| {
        let lines = text::text_lines(doc, 1).unwrap();
        lines.iter().find(|l| l.text.contains(part)).unwrap_or_else(|| panic!("{part}: {lines:?}")).baseline()
    };
    let style = text::BlockStyle { push_below: true, paragraphs: true, ..Default::default() };
    let (_, start) = find(&doc, "aaaa");
    let mut last = baseline(&doc, "below it")[1];
    for k in 1..=6 {
        let (index, _) = find(&doc, "aaaa");
        text::rewrite_block(&mut doc, 1, index, Some(&format!("{}{}", start.trim_end(), "\n".repeat(k))), &style).unwrap();
        let now = baseline(&doc, "below it")[1];
        assert!(last - now > 5.0, "Enter {k}: the paragraph below moved from {last} to {now}");
        last = now;
        let number = text::text_lines(&doc, 1).unwrap().into_iter().find(|l| l.text.trim() == "2").expect("the page number");
        assert_eq!(number.baseline(), [150.0, 640.0], "Enter {k}");
    }
}

/// The page number centred under the text, one row's step under the last row of the paragraph
/// that Enter pressed again and again above it brings down to it (each Enter a step of its own,
/// Dokuman): the number is no row of that paragraph and stays where it is. Read as the paragraph's last row (centred under a row of the paragraph, as the last row
/// of a centred paragraph would be), it moved down with the paragraph at the next Enter and ended
/// in the middle of the next page's text (the Berkshire letter, seven Enters).
#[test]
fn a_page_number_one_row_under_the_text_pushed_down_to_it_stays() {
    let row = |c: char| vec![c.to_string().repeat(4); 12].join(" ");
    let number = |n: usize| format!("BT /T1 10 Tf 1 0 0 1 217 616 Tm ({n}) Tj ET");
    let one = format!("BT /T1 10 Tf 1 0 0 1 72 700 Tm ({}) Tj ET {}", row('p'), number(1));
    let two = format!(
        "BT /T1 10 Tf 1 0 0 1 72 700 Tm ({}) Tj 1 0 0 1 72 688 Tm ({}) Tj ET BT /T1 10 Tf 1 0 0 1 72 664 Tm ({}) Tj 1 0 0 1 72 652 Tm ({}) Tj ET {}",
        row('a'),
        row('b'),
        row('c'),
        row('d'),
        number(2)
    );
    let three = format!("BT /T1 10 Tf 1 0 0 1 72 700 Tm ({}) Tj ET {}", row('q'), number(3));
    let mut doc = book_of([one, two, three]);
    let find = |doc: &Document, start: &str| {
        let blocks = text::text_blocks(doc, 1).unwrap();
        let i = blocks.iter().position(|b| b.editor_text.starts_with(start)).unwrap_or_else(|| panic!("{start}: {blocks:?}"));
        (i, blocks[i].reflow_text.clone())
    };
    let style = text::BlockStyle { push_below: true, paragraphs: true, list_item: true, ..Default::default() };
    let (_, start) = find(&doc, "aaaa");
    for k in 1..=6 {
        let (index, _) = find(&doc, "aaaa");
        let style = text::BlockStyle { rows_made: k - 1, ..style.clone() };
        text::rewrite_block(&mut doc, 1, index, Some(&format!("{}{}", start.trim_end(), "\n".repeat(k))), &style).unwrap();
        let lines = text::text_lines(&doc, 1).unwrap();
        let last = lines.iter().find(|l| l.text.starts_with("dddd")).expect("the last row of the paragraph below");
        assert!((last.baseline()[1] - (652.0 - 12.0 * k as f64)).abs() < 0.05, "Enter {k}: {lines:?}");
        let number = lines.iter().find(|l| l.text.trim() == "2").expect("the page number");
        assert_eq!(number.baseline(), [217.0, 616.0], "Enter {k}");
        let blocks = text::text_blocks(&doc, 1).unwrap();
        assert!(blocks.iter().any(|b| b.editor_text.trim() == "2"), "Enter {k}: the number is read alone: {blocks:?}");
    }
}

/// A page number in the middle of a compass rose whose four letters are text too (book
/// `1903e365`, page 33): one letter stands under the number and one over it, and all of them are
/// the page's furniture. They were moved down with a paragraph split just above them (Enter), two
/// of them were then read as one paragraph, and the split one had another number on the page than
/// before: what was typed next wrote its first half a second time. Nor is the distance to the
/// number a gap between paragraphs, which the second half would be set apart by.
#[test]
fn a_page_number_in_an_ornament_with_letters_stays_when_the_paragraph_above_it_is_split() {
    let foot = |n: usize| {
        format!(
            "BT /T1 1.6 Tf 1 0 0 1 152 31 Tm (G) Tj 1 0 0 1 152 51 Tm (K) Tj 1 0 0 1 142 41 Tm (B) Tj 1 0 0 1 162 41 Tm (D) Tj \
             /T1 9 Tf 1 0 0 1 150.5 38 Tm ({n}) Tj ET"
        )
    };
    let body = "BT /T1 10 Tf 12 TL 1 0 0 1 72 104 Tm (aaaa bbbb cccc dddd eeee ffff gggg hhhh iiii jjjj) Tj T* \
                (kkkk llll mmmm nnnn oooo pppp qqqq rrrr ssss tttt) Tj T* (uuuu vvvv wwww.) Tj ET";
    let mut doc = book_of([foot(1), format!("{} {body}", foot(2)), foot(3)]);
    let before = text::text_blocks(&doc, 1).unwrap();
    assert_eq!(text::page_furniture(&doc, 1).unwrap(), [1, 2, 3, 4, 5], "{:?}", before.iter().map(|b| &b.editor_text).collect::<Vec<_>>());
    let index = before.iter().position(|b| b.editor_text.starts_with("aaaa")).expect("the paragraph");
    let draft = before[index].reflow_text.replacen("nnnn ", "nnnn\n", 1);
    let style = text::BlockStyle { push_below: true, paragraphs: true, ..Default::default() };
    text::rewrite_block(&mut doc, 1, index, Some(&draft), &style).unwrap();
    let doc = reopen(&doc);
    let after = text::text_blocks(&doc, 1).unwrap();
    // The five pieces of the foot are read after the text, whose paragraph is now two.
    let foot = after.len() - 5;
    for (old, new) in before[1..6].iter().zip(&after[foot..]) {
        assert_eq!((&old.editor_text, old.rect), (&new.editor_text, new.rect));
    }
    let halves: Vec<&str> = after[index..foot].iter().map(|b| b.reflow_text.as_str()).collect();
    assert_eq!(halves, draft.split('\n').collect::<Vec<_>>());
    // The halves are a row apart, as the paragraph's rows are.
    let lines = text::text_lines(&doc, 1).unwrap();
    let baseline = |word: &str| lines.iter().find(|l| l.text.contains(word)).expect("the row").baseline()[1];
    assert!((baseline("nnnn") - baseline("oooo") - 12.0).abs() < 0.1, "{} {}", baseline("nnnn"), baseline("oooo"));
}

/// The same as `a_page_number_in_an_ornament_with_letters_stays_when_the_paragraph_above_it_is_split`,
/// without a word about where in the page's list the ornament comes.
#[test]
fn an_ornament_at_the_foot_stays_wherever_it_is_listed() {
    let body = "BT /T1 10 Tf 12 TL 1 0 0 1 72 104 Tm (aaaa bbbb cccc dddd eeee ffff gggg hhhh iiii jjjj) Tj T* \
                (kkkk llll mmmm nnnn oooo pppp qqqq rrrr ssss tttt) Tj T* (uuuu vvvv wwww.) Tj ET";
    let foot = |n: usize| {
        format!(
            "BT /T1 1.6 Tf 1 0 0 1 152 31 Tm (G) Tj 1 0 0 1 152 51 Tm (K) Tj 1 0 0 1 142 41 Tm (B) Tj 1 0 0 1 162 41 Tm (D) Tj \
             /T1 9 Tf 1 0 0 1 150.5 38 Tm ({n}) Tj ET"
        )
    };
    for page in [format!("{} {body}", foot(2)), format!("{body} {}", foot(2))] {
        let mut doc = book_of([foot(1), page, foot(3)]);
        let pieces = |doc: &Document| {
            let mut pieces: Vec<(String, [f64; 4])> =
                text::text_blocks(doc, 1).unwrap().into_iter().filter(|b| b.rect[3] < 65.0).map(|b| (b.editor_text, b.rect)).collect();
            pieces.sort_by(|a, b| a.0.cmp(&b.0));
            pieces
        };
        let (blocks, before) = (text::text_blocks(&doc, 1).unwrap(), pieces(&doc));
        let furniture = text::page_furniture(&doc, 1).unwrap();
        let mut named: Vec<&str> = furniture.iter().map(|i| blocks[*i].editor_text.as_str()).collect();
        named.sort_unstable();
        assert_eq!(named, ["2", "B", "D", "G", "K"]);
        let index = blocks.iter().position(|b| b.editor_text.starts_with("aaaa")).unwrap();
        let draft = blocks[index].reflow_text.replacen("nnnn ", "nnnn\n", 1);
        let style = text::BlockStyle { push_below: true, paragraphs: true, ..text::BlockStyle::default() };
        text::rewrite_block(&mut doc, 1, index, Some(&draft), &style).unwrap();
        let doc = reopen(&doc);
        assert_eq!(pieces(&doc), before);
        let after = text::text_blocks(&doc, 1).unwrap();
        let halves: Vec<&str> = after.iter().filter(|b| b.rect[3] >= 65.0).map(|b| b.reflow_text.as_str()).collect();
        assert_eq!(halves, draft.split('\n').collect::<Vec<_>>());
    }
}
