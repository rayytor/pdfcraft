//! A justified paragraph drawn the way InDesign writes it (Dokuman): each row stretched to one
//! right edge with word spacing (`Tw`), a row's first word in its own run with no spacing, some
//! letters in a second subset of the same font (one `/BaseFont`, another resource), and the first
//! row ending in a stretched space. Typing one character must change only the row it lands in, in
//! the same letters, still stretched to the edge.

use super::*;

const EDGE: f64 = 272.0;
const LEFT: f64 = 72.0;
/// Every glyph of both subsets is half an em wide: 5 points at 10 Tf.
const GLYPH: f64 = 5.0;

/// `rows`: each row's runs, as (font, text); the rows but the last are stretched to `EDGE`.
fn subsets_page(rows: &[&[(&str, &str)]], stretch: bool) -> Document {
    let mut content = String::from("BT\n");
    let mut y = 700.0;
    for (index, row) in rows.iter().enumerate() {
        let text: String = row.iter().map(|(_, t)| *t).collect();
        let body = text.trim_end();
        let spaces = body.matches(' ').count();
        let last = index + 1 == rows.len();
        // Word spacing that brings the row's last letter to the edge.
        let tw = if !stretch || last || spaces == 0 { 0.0 } else { (EDGE - LEFT - body.chars().count() as f64 * GLYPH) / spaces as f64 };
        content.push_str(&format!("1 0 0 1 {LEFT} {y} Tm\n"));
        for (run, (font, piece)) in row.iter().enumerate() {
            // The first run of a row is set without word spacing, as InDesign writes a word that
            // opens a row.
            let spacing = if run == 0 { 0.0 } else { tw };
            content.push_str(&format!("/{font} 10 Tf {spacing} Tw ({piece}) Tj\n"));
        }
        y -= 12.0;
    }
    content.push_str("ET");
    fonts_page(&content)
}

/// A page showing `content`, with fonts `/T1` and `/C1`: two subsets of one Times, every glyph half an em wide,
/// and `/I1`, its italic.
fn fonts_page(content: &str) -> Document {
    let widths = vec!["500"; 91].join(" ");
    let font = |name: &str| {
        format!("<< /Type /Font /Subtype /TrueType /BaseFont /{name} /FirstChar 32 /LastChar 122 /Widths [{widths}] /Encoding /WinAnsiEncoding >>")
    };
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /T1 5 0 R /C1 6 0 R /I1 7 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        font("ABCDEF+Times"),
        // The same name: InDesign's second subset of one face.
        font("ABCDEF+Times"),
        font("ABCDEF+Times-Italic"),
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

fn paragraph() -> Document {
    subsets_page(
        &[
            // Ends in a stretched space, so the paragraph's box reaches past the edge (as the book's).
            &[("T1", "aaaaa"), ("T1", " bbbbb ccccc ddddd eeeee fffff ")],
            &[("T1", "ggggg"), ("C1", " hhhhh"), ("T1", " iiiii jjjjj kkkkk lllll")],
            // The first word in two subsets: `m` from one, the rest from the other, touching.
            &[("T1", "m"), ("C1", "mmmmmm"), ("T1", " nnnnn ooooo ppppp qqqqq")],
            &[("T1", "rrrrrrrrrr sssss")],
        ],
        true,
    )
}

/// Each row's word boxes, in row order (the lines on one baseline joined).
fn row_ends(doc: &Document) -> Vec<(f64, Vec<[f64; 4]>)> {
    let lines = text::text_lines(doc, 0).unwrap();
    let mut rows: Vec<(f64, Vec<[f64; 4]>)> = Vec::new();
    for line in lines {
        let y = line.baseline()[1];
        match rows.iter_mut().find(|(b, _)| (b - y).abs() < 0.5) {
            Some((_, ink)) => ink.extend(line.ink.iter().copied()),
            None => rows.push((y, line.ink.clone())),
        }
    }
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    rows
}

#[test]
fn a_row_wrap_inside_a_word_drawn_from_two_subsets_is_not_a_kept_line_break() {
    let doc = paragraph();
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    assert_eq!(blocks[0].rows.len(), 4);
    assert!(!blocks[0].reflow_text.contains('\n'), "every row is a wrap: {:?}", blocks[0].reflow_text);
}

#[test]
fn typing_in_a_justified_paragraph_of_several_subsets_keeps_letters_edges_and_other_rows() {
    let mut doc = paragraph();
    let before = row_ends(&doc);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    let draft = block.reflow_text.replacen("hhhhh", "hhhhhz", 1);
    let style = text::BlockStyle { push_below: true, ..Default::default() };
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &style).unwrap();
    let doc = reopen(&doc);
    let content = String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned();
    // No letter is stretched or squeezed: a run measured in its first run's font and spacing came
    // out up to 1.7 times as wide.
    let ops = pdfcraft_content::parse(content.as_bytes()).ops;
    for op in ops.iter().filter(|op| op.is("Tz")) {
        assert_eq!(op.operands.first().and_then(|o| o.as_f64()), Some(100.0), "{content}");
    }
    let after = row_ends(&doc);
    assert_eq!(after.len(), 4, "{after:?}");
    let end = |row: &(f64, Vec<[f64; 4]>)| row.1.iter().map(|b| b[2]).fold(f64::MIN, f64::max);
    // The rows the edit doesn't reach are drawn as they were.
    for r in [0, 2, 3] {
        assert_eq!(before[r].1, after[r].1, "row {r}");
    }
    // The edited row is still stretched to the edge, in letters of their own width.
    assert!((end(&after[1]) - EDGE).abs() < 0.05, "{after:?}");
    let first_word = after[1].1.iter().min_by(|a, b| a[0].total_cmp(&b[0])).unwrap();
    assert!((first_word[2] - first_word[0] - 5.0 * GLYPH).abs() < 0.05, "{first_word:?}");
    assert!((before[1].0 - after[1].0).abs() < 0.01, "the row keeps its baseline");
    let text: String = text::text_blocks(&doc, 0).unwrap()[0].text.clone();
    assert!(text.contains("hhhhhz iiiii"), "{text}");
}

/// The edge a justified paragraph is stretched to is told from its rows; ragged rows that happen
/// to end together, with the font's own space between their words, are not justified.
#[test]
fn only_stretched_rows_make_a_justified_paragraph() {
    let doc = paragraph();
    let lines = text::text_lines(&doc, 0).unwrap();
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    let edge = text_regions_justified_edge(&block, &lines).expect("justified");
    assert!((edge - EDGE).abs() < 0.05, "{edge}");
    // The same rows with plain spaces: none reaches the edge but by its letters.
    let ragged = subsets_page(&[&[("T1", "aaaaa bbbbb")], &[("T1", "ccccc ddddd")], &[("T1", "eeeee")]], false);
    let lines = text::text_lines(&ragged, 0).unwrap();
    let block = text::text_blocks(&ragged, 0).unwrap().remove(0);
    assert_eq!(block.rows.len(), 3, "{block:?}");
    assert_eq!(text_regions_justified_edge(&block, &lines), None);
}

fn text_regions_justified_edge(block: &TextBlock, lines: &[TextLine]) -> Option<f64> {
    text::justified_edge(block, lines)
}

/// Typing into a two-row paragraph whose first row is indented and reaches the column's edge, and
/// whose second row is its last: the two rows are one paragraph (they were two, so the first row
/// was edited alone and kept its width), and the measured draft doesn't take in the paragraph below
/// (whose lines the rewrite moves by a rounding error), which pushed it down by its own height.
#[test]
fn an_indented_first_row_and_a_short_last_row_are_one_paragraph() {
    // A paragraph of two rows, then one of three: all stretched to the edge at 272 but last rows.
    let row = |x: f64, y: f64, text: &str, last: bool| {
        let spaces = text.matches(' ').count();
        let tw = if last { 0.0 } else { (EDGE - x - text.chars().count() as f64 * GLYPH) / spaces as f64 };
        format!("1 0 0 1 {x} {y} Tm {tw} Tw ({text}) Tj\n")
    };
    let mut content = String::from("BT /T1 10 Tf\n");
    content.push_str(&row(92.0, 700.0, "aaaaa bbbbb ccccc ddddd eeeee", false));
    content.push_str(&row(LEFT, 688.0, "fffff ggggg", true));
    content.push_str(&row(92.0, 676.0, "hhhhh iiiii jjjjj kkkkk lllll", false));
    content.push_str(&row(LEFT, 664.0, "mmmmm nnnnn ooooo ppppp qqqqq rrr", false));
    content.push_str(&row(LEFT, 652.0, "sssss", true));
    content.push_str("ET");
    let mut doc = fonts_page(&content);
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.iter().map(|b| b.rows.len()).collect::<Vec<_>>(), [2, 3], "{blocks:?}");
    assert_eq!(blocks[0].reflow_text.trim_end(), "aaaaa bbbbb ccccc ddddd eeeee fffff ggggg");
    let draft = blocks[0].reflow_text.replacen("bbbbb", "bbbbb zz", 1);
    let layout = text::text_edit_layout(&doc, 0, 0, &draft, &text::BlockStyle::default()).unwrap();
    let measured = layout.draft_rect.unwrap();
    assert!((measured[1] - blocks[0].rect[1]).abs() < 0.5, "{measured:?} for {:?}", blocks[0].rect);
    let below = row_ends(&doc)[2..].to_vec();
    let style = text::BlockStyle { push_below: true, ..Default::default() };
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &style).unwrap();
    let after = row_ends(&doc);
    assert_eq!(after.len(), 5, "the paragraph still fits in two rows: {after:?}");
    assert_eq!(after[2..].to_vec(), below, "the paragraph below stays where it was");
    let end = after[0].1.iter().map(|b| b[2]).fold(f64::MIN, f64::max);
    assert!((end - EDGE).abs() < 0.05, "the first row is still stretched to the edge: {after:?}");
}

/// A tagged page whose content marks each of three words `/P` with its own `/MCID`. The structure
/// tree decides: as `/Span` children of one `/P` element (InDesign) they are one paragraph; as
/// three `/P` elements, three.
#[test]
fn words_tagged_p_in_the_content_are_one_paragraph_when_the_structure_tree_says_so() {
    let page = |kids: &str, elements: &[&str]| {
        let content = "BT /T1 10 Tf 1 0 0 1 72 700 Tm /P <</MCID 0>> BDC (aaaaa ) Tj EMC /P <</MCID 1>> BDC (bbbbb ) Tj EMC \
                       /P <</MCID 2>> BDC (ccccc) Tj EMC ET";
        let widths = vec!["500"; 91].join(" ");
        let mut objs: Vec<String> = vec![
            "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 6 0 R /MarkInfo << /Marked true >> >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /StructParents 0 /Resources << /Font << /T1 5 0 R >> >> >>".into(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            format!(
                "<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+Times /FirstChar 32 /LastChar 122 /Widths [{widths}] /Encoding /WinAnsiEncoding >>"
            ),
            format!("<< /Type /StructTreeRoot /K [{kids}] /ParentTree << /Nums [0 [8 0 R 9 0 R 10 0 R]] >> >>"),
        ];
        objs.extend(elements.iter().map(|e| e.to_string()));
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
    };
    // Object 7 is the paragraph, 8 to 10 the spans of its words.
    let spans = page(
        "7 0 R",
        &[
            "<< /Type /StructElem /S /P /P 6 0 R /K [8 0 R 9 0 R 10 0 R] >>",
            "<< /Type /StructElem /S /Span /P 7 0 R /Pg 3 0 R /K 0 >>",
            "<< /Type /StructElem /S /Span /P 7 0 R /Pg 3 0 R /K 1 >>",
            "<< /Type /StructElem /S /Span /P 7 0 R /Pg 3 0 R /K 2 >>",
        ],
    );
    let blocks = text::text_blocks(&spans, 0).unwrap();
    assert_eq!(blocks.iter().map(|b| b.text.trim()).collect::<Vec<_>>(), ["aaaaa bbbbb ccccc"]);
    // Object 7 is a section, 8 to 10 three paragraphs.
    let paragraphs = page(
        "7 0 R",
        &[
            "<< /Type /StructElem /S /Sect /P 6 0 R /K [8 0 R 9 0 R 10 0 R] >>",
            "<< /Type /StructElem /S /P /P 7 0 R /Pg 3 0 R /K 0 >>",
            "<< /Type /StructElem /S /P /P 7 0 R /Pg 3 0 R /K 1 >>",
            "<< /Type /StructElem /S /P /P 7 0 R /Pg 3 0 R /K 2 >>",
        ],
    );
    assert_eq!(text::text_blocks(&paragraphs, 0).unwrap().len(), 3);
}

/// A paragraph that grows by a row pushes the one below down, and that one holds a tab drawn as a
/// glyph with an `/ActualText` of U+0009 (InDesign's numbered list items). Its lines also own the
/// marked-content operators around the tab, which show nothing; moving refused them as operators
/// that "cannot be moved".
#[test]
fn growing_a_paragraph_pushes_down_one_below_whose_tab_has_actual_text() {
    let mut content = String::from("BT /T1 10 Tf\n");
    content.push_str("1 0 0 1 72 700 Tm (aaaaa bbbbb ccccc) Tj\n");
    content.push_str("1 0 0 1 72 688 Tm (ddddd eeeee) Tj\n");
    content.push_str("1 0 0 1 72 640 Tm (1.) Tj /Span << /ActualText <FEFF0009> >> BDC ( ) Tj EMC (fffff ggggg) Tj\n");
    content.push_str("ET");
    let mut doc = fonts_page(&content);
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 2, "{blocks:?}");
    assert!(blocks[1].reflow_text.contains('\t'), "{:?}", blocks[1].reflow_text);
    let draft = format!("{} hhhhh iiiii jjjjj kkkkk lllll mmmmm nnnnn ooooo", blocks[0].reflow_text.trim_end());
    let style = text::BlockStyle { push_below: true, ..Default::default() };
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &style).unwrap();
    let doc = reopen(&doc);
    let rows = row_ends(&doc);
    let below = rows.last().unwrap();
    assert!(below.0 < 639.0, "the paragraph below moved down: {rows:?}");
    let after = text::text_blocks(&doc, 0).unwrap();
    let text = &after.last().unwrap().reflow_text;
    assert!(text.starts_with("1.\tfffff"), "{text:?}");
}

/// A numbered item as InDesign writes it: the number, then a tab in a text object of its own (the
/// font's space with an `/ActualText` of U+0009), then the text at the tab stop in another. A
/// rewrite of the row asked the font for a tab glyph it doesn't have ("the source font cannot show
/// the replacement text"), even for the paragraph's own text unchanged; the tab is now the gap the
/// source drew, and still reads as a tab.
#[test]
fn a_tab_drawn_as_a_gap_to_a_tab_stop_stays_that_gap_in_a_rewritten_row() {
    let mut content = String::from("BT /T1 10 Tf 1 0 0 1 72 700 Tm (1.) Tj ET\n");
    content.push_str("BT /Span << /ActualText <FEFF0009> >> BDC /T1 10 Tf 1 0 0 1 82 700 Tm ( ) Tj EMC ET\n");
    content.push_str("BT /T1 10 Tf 1 0 0 1 100 700 Tm (aaaaa bbbbb) Tj ET\n");
    content.push_str("BT /T1 10 Tf 1 0 0 1 100 688 Tm (ccccc ddddd eeeee) Tj ET");
    let source = fonts_page(&content);
    let blocks = text::text_blocks(&source, 0).unwrap();
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    let text = blocks[0].reflow_text.clone();
    // No space is read in after the tab: it already parts the words.
    assert!(text.starts_with("1.\taaaaa"), "{text:?}");
    let style = text::BlockStyle { push_below: true, ..Default::default() };
    let mut same = source.clone();
    text::rewrite_block(&mut same, 0, 0, Some(&text), &style).unwrap();
    let mut doc = source.clone();
    text::rewrite_block(&mut doc, 0, 0, Some(&format!("zz {text}")), &style).unwrap();
    let doc = reopen(&doc);
    let after = text::text_blocks(&doc, 0).unwrap();
    assert!(after[0].reflow_text.starts_with("zz 1.\taaaaa bbbbb"), "{:?}", after[0].reflow_text);
    // "zz 1." ends at 97; the tab still spans the 18 points from the number's end to the stop.
    let rows = row_ends(&doc);
    let words: Vec<[f64; 4]> = rows[0].1.clone();
    let aaaaa = words.iter().find(|b| (b[2] - b[0] - 5.0 * GLYPH).abs() < 0.05 && b[0] > 97.0).expect("aaaaa");
    assert!((aaaaa[0] - 115.0).abs() < 0.05, "{words:?}");
    assert_eq!(rows[1], row_ends(&source)[1], "the second row is left as it was");
}

/// A ragged paragraph whose rows happen to end near one edge, the first after a list number and a
/// tab: the tab's wide gap is not a stretched word space, so the paragraph is not justified.
#[test]
fn a_tab_after_a_list_number_does_not_make_a_ragged_paragraph_look_justified() {
    let mut content = String::from("BT /T1 10 Tf\n");
    content.push_str("1 0 0 1 72 700 Tm (1.) Tj 1 0 0 1 100 700 Tm (aaaaa bbbbb ccccc ddddd eeeee) Tj\n");
    content.push_str("1 0 0 1 100 688 Tm (fffff ggggg hhhhh iiiii jjjjjj) Tj\n");
    content.push_str("1 0 0 1 100 676 Tm (kkkkk) Tj\nET");
    let doc = fonts_page(&content);
    let lines = text::text_lines(&doc, 0).unwrap();
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    assert_eq!(text_regions_justified_edge(&blocks[0], &lines), None);
}

/// A list item with a hanging indent that grows by a row: the new row starts where the item's
/// other rows do, not at its number.
#[test]
fn a_row_added_to_a_list_item_keeps_its_hanging_indent() {
    let mut content = String::from("BT /T1 10 Tf\n");
    content.push_str("1 0 0 1 72 700 Tm (1. aaaaa bbbbb ccccc) Tj\n");
    content.push_str("1 0 0 1 100 688 Tm (ddddd eeeee fffff) Tj\nET");
    let mut doc = fonts_page(&content);
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    let draft = format!("zz yy xx ww {}", blocks[0].reflow_text);
    let style = text::BlockStyle { push_below: true, ..Default::default() };
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &style).unwrap();
    let doc = reopen(&doc);
    let rows = row_ends(&doc);
    assert_eq!(rows.len(), 3, "{rows:?}");
    let start = |row: &(f64, Vec<[f64; 4]>)| row.1.iter().map(|b| b[0]).fold(f64::MAX, f64::min);
    assert!((start(&rows[0]) - 72.0).abs() < 0.05, "{rows:?}");
    for row in &rows[1..] {
        assert!((start(row) - 100.0).abs() < 0.05, "{rows:?}");
    }
}

/// Row texts by baseline, top first.
fn row_texts(doc: &Document) -> Vec<String> {
    let mut rows: Vec<(f64, String)> = Vec::new();
    for line in text::text_lines(doc, 0).unwrap() {
        let y = line.baseline()[1];
        match rows.iter_mut().find(|(b, _)| (b - y).abs() < 0.5) {
            Some((_, text)) => text.push_str(&line.text),
            None => rows.push((y, line.text.clone())),
        }
    }
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    rows.into_iter().map(|(_, t)| t.trim_end().to_owned()).collect()
}

/// A paragraph whose second part (after a line break) splits a word with a hyphen. Rewrapping it
/// by measure put the whole word on the next row: rows the edit didn't reach changed. Rows before
/// the edit, and rows after it once a row starts where a source row did, wrap where the source's
/// did, a split word with its hyphen.
#[test]
fn rows_the_edit_does_not_reach_keep_the_source_wraps_and_hyphens() {
    let mut content = String::from("BT /T1 10 Tf\n");
    for (y, text) in [(700, "aaaaa bbbbb ccccc dddd"), (688, "eeeee"), (676, "fffff ggggg hhhhh ii-"), (664, "iii jjjjj")] {
        content.push_str(&format!("1 0 0 1 72 {y} Tm ({text}) Tj\n"));
    }
    content.push_str("ET");
    let source = fonts_page(&content);
    let blocks = text::text_blocks(&source, 0).unwrap();
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    let text = blocks[0].reflow_text.clone();
    assert_eq!(text, "aaaaa bbbbb ccccc dddd eeeee\nfffff ggggg hhhhh iiiii jjjjj");
    let style = text::BlockStyle { push_below: true, ..Default::default() };
    // An edit in the last row: the rows above stay as they were, the split word too.
    let mut doc = source.clone();
    text::rewrite_block(&mut doc, 0, 0, Some(&text.replacen("jjjjj", "jjjjj kk", 1)), &style).unwrap();
    let doc = reopen(&doc);
    assert_eq!(row_texts(&doc), ["aaaaa bbbbb ccccc dddd", "eeeee", "fffff ggggg hhhhh ii-", "iii jjjjj kk"]);
    assert_eq!(row_ends(&doc)[..3], row_ends(&source)[..3]);
    // An edit in the first part that adds a row: the second part moves down a row as it was.
    let mut doc = source.clone();
    text::rewrite_block(&mut doc, 0, 0, Some(&text.replacen("bbbbb", "bbbbb zzzzz yyyyy xxxxx", 1)), &style).unwrap();
    let doc = reopen(&doc);
    assert_eq!(row_texts(&doc), ["aaaaa bbbbb zzzzz", "yyyyy xxxxx ccccc dddd", "eeeee", "fffff ggggg hhhhh ii-", "iii jjjjj"]);
}

/// A row drawn with two spaces after its last word: the reflow text has one there, so a re-wrap
/// that puts the next word on the same row doesn't show a double gap, and the row is still kept as
/// it was when the edit is elsewhere.
#[test]
fn spaces_a_row_ends_in_are_one_word_gap_in_the_reflow_text() {
    let content = "BT /T1 10 Tf 1 0 0 1 72 700 Tm (aaaaa bbbbb ccccc dddd  ) Tj 1 0 0 1 72 688 Tm (eeeee fffff ggggg hhhhh) Tj ET";
    let source = fonts_page(content);
    let text = text::text_blocks(&source, 0).unwrap()[0].reflow_text.clone();
    assert_eq!(text, "aaaaa bbbbb ccccc dddd eeeee fffff ggggg hhhhh");
    let style = text::BlockStyle { push_below: true, ..Default::default() };
    let mut doc = source.clone();
    text::rewrite_block(&mut doc, 0, 0, Some(&text.replacen("hhhhh", "hhhhh i", 1)), &style).unwrap();
    let doc = reopen(&doc);
    assert_eq!(row_ends(&doc)[0], row_ends(&source)[0], "the first row is kept");
    let mut doc = source.clone();
    text::rewrite_block(&mut doc, 0, 0, Some(&text.replacen("aaaaa ", "", 1)), &style).unwrap();
    let doc = reopen(&doc);
    assert_eq!(row_texts(&doc), ["bbbbb ccccc dddd eeeee", "fffff ggggg hhhhh"]);
}

/// A long paragraph edited the way Dokuman does, in its reflow text: every row break of the
/// editor text differs from it, and past the aligner's limit of changed words the whole draft took
/// the first run's style. A word in italics (a law report's "Id.") keeps them.
#[test]
fn a_long_paragraph_edited_in_its_reflow_text_keeps_each_words_font() {
    let mut content = String::from("BT /T1 10 Tf\n");
    for row in 0..40 {
        let y = 700 - 12 * row;
        if row == 30 {
            content.push_str(&format!("1 0 0 1 72 {y} Tm (aaaaa ) Tj /I1 10 Tf (zzzzz) Tj /T1 10 Tf ( ccccc ddddd) Tj\n"));
        } else {
            content.push_str(&format!("1 0 0 1 72 {y} Tm (aaaaa bbbbb ccccc ddddd) Tj\n"));
        }
    }
    content.push_str("ET");
    let mut doc = fonts_page(&content);
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    assert!(!blocks[0].reflow_text.contains('\n'));
    let draft = format!("yy {}", blocks[0].reflow_text);
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle::default()).unwrap();
    let doc = reopen(&doc);
    let lines = text::text_lines(&doc, 0).unwrap();
    let zzzzz = lines.iter().find(|l| l.text.contains("zzzzz")).expect("zzzzz");
    assert_eq!(zzzzz.font, "I1", "{lines:?}");
}

#[test]
fn the_alignment_a_page_sets_a_paragraph_in_is_told_to_an_editor() {
    use crate::added::Align;
    // The justified paragraph, a left-aligned row below it, and a title centred on the page (600 wide).
    let doc = paragraph();
    assert_eq!(text::block_alignment(&doc, 0, 0).unwrap(), Some(Align::Justify));
    let centred =
        fonts_page("BT /T1 10 Tf 1 0 0 1 275 700 Tm (aaaaaaaaaa) Tj ET BT /T1 10 Tf 1 0 0 1 72 600 Tm (bbbbbbbbbbbbbbbbbbbbbbbbbbbb) Tj ET");
    let blocks = text::text_blocks(&centred, 0).unwrap();
    let title = blocks.iter().position(|b| b.text.starts_with('a')).unwrap();
    let plain = blocks.iter().position(|b| b.text.starts_with('b')).unwrap();
    assert_eq!(text::block_alignment(&centred, 0, title).unwrap(), Some(Align::Center));
    assert_eq!(text::block_alignment(&centred, 0, plain).unwrap(), None);
    assert_eq!(text::block_alignment(&centred, 0, 9).unwrap(), None);
}
