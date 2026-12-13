//! The word gaps of a rewritten justified paragraph (Dokuman): a font with no space glyph (TeX's
//! Type 1 fonts, whose spaces are only moves) is rewritten with the gap its paragraph draws, rows
//! the paragraph's source shrank still end at its edge, and a row a wrap ends (the next word did not
//! fit in it) reaches the edge however wide its gaps come to be, as in a word processor.

use super::*;

const LEFT: f64 = 72.0;
/// Every letter is half an em wide: 5 points at 10 Tf.
const GLYPH: f64 = 5.0;

/// A page showing `content` with font `/T1` (every letter half an em wide), whose encoding is `encoding`
/// and whose code 32 is `space` thousandths of an em wide.
fn page(content: &str, encoding: &str, space: u32) -> Document {
    let widths = std::iter::once(space.to_string()).chain(std::iter::repeat_n("500".to_string(), 90)).collect::<Vec<_>>().join(" ");
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /T1 5 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!("<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+Times /FirstChar 32 /LastChar 122 /Widths [{widths}] /Encoding {encoding} >>"),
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

/// Each row's words (touching letter boxes joined) as [left, right], top row first.
fn row_words(doc: &Document) -> Vec<Vec<[f64; 2]>> {
    let lines = text::text_lines(doc, 0).unwrap();
    let mut rows: Vec<(f64, Vec<[f64; 2]>)> = Vec::new();
    for line in lines.iter().filter(|l| !l.text.trim().is_empty()) {
        let y = line.baseline()[1];
        let boxes = line.ink.iter().map(|b| [b[0], b[2]]);
        match rows.iter_mut().find(|(b, _)| (b - y).abs() < 0.5) {
            Some((_, ink)) => ink.extend(boxes),
            None => rows.push((y, boxes.collect())),
        }
    }
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    rows.into_iter()
        .map(|(_, mut boxes)| {
            boxes.sort_by(|a, b| a[0].total_cmp(&b[0]));
            let mut words: Vec<[f64; 2]> = Vec::new();
            for b in boxes {
                match words.last_mut() {
                    Some(last) if b[0] - last[1] <= 1.0 => last[1] = last[1].max(b[1]),
                    _ => words.push(b),
                }
            }
            words
        })
        .collect()
}

/// A TeX paragraph: a font whose code 32 draws a bullet, so no code draws a space, each row's
/// words set apart by moves in `TJ`, the gaps stretched or shrunk to bring every row but the last
/// to one edge (204 pt). The last row has the font's own gap, a quarter of an em (2.5 pt). The
/// rewrite gives every row that gap, not a guess of a third of an em, so the last row keeps it,
/// and no row the paragraph's own wraps hold to reaches past the edge.
#[test]
fn a_font_without_a_space_is_rewritten_with_the_gap_its_paragraph_draws() {
    const EDGE: f64 = 204.0;
    // Each row's words and its gap in thousandths of an em: 3.0 pt, 1.75 pt, 4.25 pt, 2.5 pt.
    let rows: [(&[&str], i32); 4] = [
        (&["aaaa", "bbbbb", "ccccc", "ddddd", "eeeee"], 300),
        (&["fffff", "ggggg", "hhhhh", "iiiii", "jjjjj"], 175),
        (&["kkkkk", "llll", "mmmmm", "nnnnn", "oooo"], 425),
        (&["pppp", "rrrr", "ssss"], 250),
    ];
    let mut content = String::from("BT /T1 10 Tf");
    for (i, (words, gap)) in rows.iter().enumerate() {
        let shown: Vec<String> = words.iter().map(|w| format!("({w})")).collect();
        content.push_str(&format!(" 1 0 0 1 {LEFT} {} Tm [{}] TJ", 700 - 12 * i, shown.join(&format!(" -{gap} "))));
    }
    content.push_str(" ET");
    let mut doc = page(&content, "<< /BaseEncoding /WinAnsiEncoding /Differences [32 /bullet] >>", 500);
    let before = row_words(&doc);
    assert_eq!(before.len(), 4);
    for row in &before[..3] {
        assert!((row.last().unwrap()[1] - EDGE).abs() < 0.01, "{row:?}");
    }
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    assert!(text::justified_edge(&block, &text::text_lines(&doc, 0).unwrap()).is_some(), "{block:?}");

    let draft = format!("qq {}", block.reflow_text);
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle::default()).unwrap();
    let after = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(after[0].text.split_whitespace().collect::<Vec<_>>(), draft.split_whitespace().collect::<Vec<_>>());
    let rows = row_words(&doc);
    let words: usize = rows.iter().map(Vec::len).sum();
    assert_eq!(words, draft.split_whitespace().count(), "every word stands apart: {rows:?}");
    for row in &rows {
        let end = row.last().unwrap()[1];
        assert!(end <= EDGE + 0.3, "a row reaches past the edge, to {end}: {rows:?}");
    }
    let last = rows.last().unwrap();
    assert!(last.len() >= 2, "{rows:?}");
    for pair in last.windows(2) {
        let gap = pair[1][0] - pair[0][1];
        assert!((gap - 2.5).abs() < 0.2, "the last row's gap is {gap}, not the paragraph's 2.5: {rows:?}");
    }
}

/// A justified paragraph (word spacing brings its rows to 184 pt) whose first row's last word
/// grows too long for it: the row keeps four words, 21.5 pt short of the edge. The next word did
/// not fit, so its three gaps widen by over 7 pt each and it reaches the edge: in a justified
/// paragraph only the last row stops short (Word and Google Docs do the same). Until December 2026
/// such a row widened its gaps by a quarter of an em at most and stayed short, which in the middle
/// of a paragraph read as a mistake.
#[test]
fn a_row_left_far_short_of_a_justified_edge_by_a_word_that_did_not_fit_reaches_it() {
    const EDGE: f64 = 184.0;
    // Letters 5 pt, spaces 2.5 pt: 20 letters and four spaces are 110 pt, half a point short.
    let rows = ["aaaa bbbb cccc dddd eeee", "ffff gggg hhhh iiii jjjj", "kkkk llll mm"];
    let mut content = String::from("BT /T1 10 Tf");
    for (i, row) in rows.iter().enumerate() {
        let tw = if i + 1 < rows.len() { 0.5 } else { 0.0 };
        content.push_str(&format!(" {tw} Tw 1 0 0 1 {LEFT} {} Tm ({row}) Tj", 700 - 12 * i));
    }
    content.push_str(" ET");
    let mut doc = page(&content, "/WinAnsiEncoding", 250);
    let before = row_words(&doc);
    assert!((before[0].last().unwrap()[1] - EDGE).abs() < 0.01, "{before:?}");

    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    let draft = block.reflow_text.replace("eeee", "eeeeeeeeeeee");
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle::default()).unwrap();
    let rows = row_words(&doc);
    let first = &rows[0];
    assert_eq!(first.len(), 4, "{rows:?}");
    assert!((first.last().unwrap()[1] - EDGE).abs() < 0.5, "the first row ends at {}: {rows:?}", first.last().unwrap()[1]);
    // The last row keeps the paragraph's own gaps.
    let last = rows.last().unwrap();
    assert!(last.windows(2).all(|w| (w[1][0] - w[0][1] - 3.0).abs() < 0.6), "{rows:?}");
}

/// A line end typed into a justified paragraph (Dokuman), in a draft whose words wrap anew after
/// it: every row of the new paragraph that a wrap ends reaches the edge, those that need gaps far
/// wider than the paragraph's too, and its last row does not.
#[test]
fn rows_wrapped_after_a_typed_line_end_reach_the_justified_edge() {
    const EDGE: f64 = 184.0;
    let rows = ["aaaa bbbb cccc dddd eeee", "ffff gggg hhhh iiii jjjj", "kkkk llll mmmm nnnn oooo", "pppp qq"];
    let mut content = String::from("BT /T1 10 Tf");
    for (i, row) in rows.iter().enumerate() {
        let tw = if i + 1 < rows.len() { 0.5 } else { 0.0 };
        content.push_str(&format!(" {tw} Tw 1 0 0 1 {LEFT} {} Tm ({row}) Tj", 700 - 12 * i));
    }
    content.push_str(" ET");
    let mut doc = page(&content, "/WinAnsiEncoding", 250);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    let text = block.reflow_text.replace("jjjj", "jjjjjjjjjjjjjjjj");
    let at = text.find("cccc").unwrap();
    let draft = format!("{}\n{}", text[..at].trim_end(), &text[at..]);
    let style = text::BlockStyle { paragraphs: true, push_below: true, list_item: true, ..Default::default() };
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &style).unwrap();
    let rows = row_words(&doc);
    let words: usize = rows.iter().map(Vec::len).sum();
    assert_eq!(words, draft.split_whitespace().count(), "{rows:?}");
    // "aaaa bbbb" ends where the line end was typed; the new paragraph's rows that a wrap ends,
    // "hhhh iiii" among them with a gap of over 70 pt, reach the edge; its last row does not.
    assert!(rows[0].last().unwrap()[1] < EDGE - 50.0, "{rows:?}");
    let (last, wrapped) = rows[1..].split_last().unwrap();
    assert!(wrapped.len() >= 3, "{rows:?}");
    for row in wrapped {
        assert!((row.last().unwrap()[1] - EDGE).abs() < 0.5, "a row ends at {}: {rows:?}", row.last().unwrap()[1]);
    }
    assert!(last.last().unwrap()[1] < EDGE - 20.0, "{rows:?}");
}

/// The same paragraph with a loose row of its own: "ffff gggg hhhh" stretched to the edge with
/// gaps over two ems wide. The first row, which the longer word leaves 24 pt short, is stretched
/// to the edge too, its gaps narrower than that row's: a short row among the source's loose ones
/// read as a mistake (a legal opinion's row left at 85% after a word was made larger and bold).
#[test]
fn a_row_left_short_in_a_paragraph_with_looser_rows_reaches_the_edge() {
    const EDGE: f64 = 184.0;
    // Row two: 12 letters (60 pt) and two gaps of 26 pt (2.5 pt spaces widened by 23.5).
    let rows = [("aaaa bbbb cccc dddd eeee", 0.5), ("ffff gggg hhhh", 23.5), ("iiii jjjj kkkk llll mmmm", 0.5), ("nnnn oo", 0.0)];
    let mut content = String::from("BT /T1 10 Tf");
    for (i, (row, tw)) in rows.iter().enumerate() {
        content.push_str(&format!(" {tw} Tw 1 0 0 1 {LEFT} {} Tm ({row}) Tj", 700 - 12 * i));
    }
    content.push_str(" ET");
    let mut doc = page(&content, "/WinAnsiEncoding", 250);
    let before = row_words(&doc);
    assert!(before[..3].iter().all(|r| (r.last().unwrap()[1] - EDGE).abs() < 0.01), "{before:?}");
    assert_eq!(text::text_blocks(&doc, 0).unwrap().len(), 1);

    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    let draft = block.reflow_text.replace("eeee", "eeeeeeeeeeee");
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle::default()).unwrap();
    let rows = row_words(&doc);
    let first = &rows[0];
    assert_eq!(first.len(), 4, "{rows:?}");
    assert!((first.last().unwrap()[1] - EDGE).abs() < 0.5, "the first row ends at {}: {rows:?}", first.last().unwrap()[1]);
    let gaps = first.windows(2).map(|w| w[1][0] - w[0][1]).fold(0.0, f64::max);
    assert!(gaps < 26.0, "{gaps}: {rows:?}");
}

/// TeX shrinks the word gaps of a tight row to 0.17 em (`-170` in its `TJ`), under the fifth of an
/// em that read as a space: the words of such a row ran together ("withnestedloops"). A kern of
/// a tenth of an em stays inside its word.
#[test]
fn a_word_gap_shrunk_to_a_sixth_of_an_em_is_a_space() {
    let doc = page("BT /T1 10 Tf 72 700 Td [(with) -170 (nested) -170 (lo) -100 (ops.)] TJ ET", "/WinAnsiEncoding", 250);
    let lines = text::text_lines(&doc, 0).unwrap();
    assert_eq!(lines[0].text, "with nested loops.");
}

/// A font with no space code shows each typed space as a move. Words one space apart are read
/// back by those moves, as the font's own text is, without `/ActualText`: Poppler read the space a
/// word's `/ActualText` ended with and the move after it as two spaces.
#[test]
fn words_one_space_apart_in_a_font_without_a_space_need_no_actual_text() {
    let content = format!("BT /T1 10 Tf 1 0 0 1 {LEFT} 700 Tm [(aaaa) -250 (bbbb) -250 (cccc)] TJ ET");
    let mut doc = page(&content, "<< /BaseEncoding /WinAnsiEncoding /Differences [32 /bullet] >>", 500);
    text::rewrite_block(&mut doc, 0, 0, Some("aaaa zz bbbb cccc"), &text::BlockStyle::default()).unwrap();
    let content = String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned();
    assert!(!content.contains("ActualText"), "{content}");
    assert_eq!(text::text_lines(&doc, 0).unwrap()[0].text, "aaaa zz bbbb cccc");
    // Two spaces together still need it.
    text::rewrite_block(&mut doc, 0, 0, Some("aaaa  bbbb"), &text::BlockStyle::default()).unwrap();
    assert_eq!(text::text_lines(&doc, 0).unwrap()[0].text, "aaaa  bbbb");
}

/// A justified paragraph with an indented first row and a long last row has rows centred near its
/// middle, but its edges are each ragged on one side only: it is no centred paragraph. Typed in, it
/// stayed justified only until its rows were taken for centred ones and each set in the middle
/// (tracemonkey p2: a row stuck out past the column's left edge).
#[test]
fn an_indented_justified_paragraph_is_not_taken_for_a_centred_one() {
    // Row 1 starts 12 pt in; rows 1 to 3 end at 184 (word spacing), the last at 164.5.
    let rows = [
        (84.0, 4.1667, "aaaa bbbb cccc dddd"),
        (72.0, 0.5, "eeee ffff gggg hhhh iiii"),
        (72.0, 0.5, "nnnn oooo pppp qqqq rrrr"),
        (72.0, 0.0, "jjjj kkkk llll mmmmm"),
    ];
    let mut content = String::from("BT /T1 10 Tf");
    for (i, (x, tw, row)) in rows.iter().enumerate() {
        content.push_str(&format!(" {tw} Tw 1 0 0 1 {x} {} Tm ({row}) Tj", 700 - 12 * i));
    }
    content.push_str(" ET");
    let mut doc = page(&content, "/WinAnsiEncoding", 250);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    assert_eq!(block.rows.len(), 4, "{block:?}");
    let draft = format!("zz {}", block.reflow_text);
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle { push_below: true, ..Default::default() }).unwrap();
    let rows = row_words(&doc);
    assert!((rows[0][0][0] - 84.0).abs() < 0.01, "the first row keeps its indent: {rows:?}");
    for row in &rows[1..] {
        assert!((row[0][0] - LEFT).abs() < 0.01, "a row starts at the left edge: {rows:?}");
    }
    for row in &rows[..rows.len() - 1] {
        let end = row.last().unwrap()[1];
        assert!((end - 184.0).abs() < 0.3, "a wrapped row ends at the edge, not at {end}: {rows:?}");
    }
}

/// A row an edit leaves a third of an em per gap short of a justified edge is stretched all the
/// way to it: a loose row reads as justified text, a short one in the middle of it as a mistake.
#[test]
fn a_row_left_a_little_short_of_a_justified_edge_is_stretched_to_it() {
    const EDGE: f64 = 184.0;
    let rows = ["aaaa bbbb cccc dddd eeee", "ffff gggg hhhh iiii jjjj", "kkkk llll mm"];
    let mut content = String::from("BT /T1 10 Tf");
    for (i, row) in rows.iter().enumerate() {
        let tw = if i + 1 < rows.len() { 0.5 } else { 0.0 };
        content.push_str(&format!(" {tw} Tw 1 0 0 1 {LEFT} {} Tm ({row}) Tj", 700 - 12 * i));
    }
    content.push_str(" ET");
    let mut doc = page(&content, "/WinAnsiEncoding", 250);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    // "eeee" no longer fits on the first row, which is left 9.5 pt short: 3.2 pt for each gap.
    let draft = block.reflow_text.replace("bbbb", "bbbbbbb");
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle::default()).unwrap();
    let rows = row_words(&doc);
    assert_eq!(rows[0].len(), 4, "{rows:?}");
    let end = rows[0].last().unwrap()[1];
    assert!((end - EDGE).abs() < 0.3, "the first row ends at {end}: {rows:?}");
}

/// The underlined words of a justified paragraph in a font without a space: wherever typing in
/// front moves them, the line starts and ends with the word. It ran on under part of the gap on
/// either side (the gap before the word took the word's style, and what justification added to
/// the gap after it was counted as the word's).
#[test]
fn an_underline_in_a_justified_paragraph_ends_at_its_words() {
    let rows: [(&[&str], i32); 4] = [
        (&["aaaa", "bbbbb", "ccccc", "ddddd", "eeeee"], 300),
        (&["fffff", "ggggg", "hhhhh", "iiiii", "jjjjj"], 175),
        (&["kkkkk", "llll", "mmmmm", "nnnnn", "oooo"], 425),
        (&["pppp", "rrrr", "ssss"], 250),
    ];
    let mut content = String::from("BT /T1 10 Tf");
    for (i, (words, gap)) in rows.iter().enumerate() {
        let shown: Vec<String> = words.iter().map(|w| format!("({w})")).collect();
        content.push_str(&format!(" 1 0 0 1 {LEFT} {} Tm [{}] TJ", 700 - 12 * i, shown.join(&format!(" -{gap} "))));
    }
    content.push_str(" ET");
    let mut doc = page(&content, "<< /BaseEncoding /WinAnsiEncoding /Differences [32 /bullet] >>", 500);
    for step in 0..6 {
        let block = text::text_blocks(&doc, 0).unwrap().remove(0);
        let (draft, ranges) = if step == 0 {
            let at = block.reflow_text.find("hhhhh").unwrap();
            (block.reflow_text.clone(), vec![text::RangeStyle { range: at..at + 5, underline: Some(true), ..Default::default() }])
        } else {
            (format!("qqq {}", block.reflow_text), Vec::new())
        };
        text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle { ranges, ..Default::default() }).unwrap();
        let lines = text::text_lines(&doc, 0).unwrap();
        let word: Vec<_> = lines.iter().filter(|l| l.underline).collect();
        assert_eq!(word.iter().map(|l| l.text.trim()).collect::<Vec<_>>(), ["hhhhh"], "step {step}");
        let left = word[0].ink[0][0];
        let right = left + 5.0 * GLYPH;
        let drawn = text::painted_paths(&doc, 0);
        assert_eq!(drawn.len(), 1, "step {step}: {drawn:?}");
        assert!((drawn[0][0] - left).abs() < 0.1 && (drawn[0][2] - right).abs() < 0.1, "step {step}: the word is at {left} to {right}: {drawn:?}");
    }
}

/// Underlining or colouring a word of a justified paragraph leaves its wraps wraps, and its rows
/// at the edge: the row's end became a line break as if typed there, which ended the stretch and
/// kept later words from flowing past it.
#[test]
fn a_word_marked_in_a_justified_paragraph_leaves_its_wraps() {
    let rows = ["aaaa bbbb cccc dddd eeee", "ffff gggg hhhh iiii jjjj", "kkkk llll mm"];
    let mut content = String::from("BT /T1 10 Tf");
    for (i, row) in rows.iter().enumerate() {
        let tw = if i + 1 < rows.len() { 0.5 } else { 0.0 };
        content.push_str(&format!(" {tw} Tw 1 0 0 1 {LEFT} {} Tm ({row}) Tj", 700 - 12 * i));
    }
    content.push_str(" ET");
    for underline in [true, false] {
        let mut doc = page(&content, "/WinAnsiEncoding", 250);
        let ends = |doc: &Document| row_words(doc).iter().map(|r| r.last().unwrap()[1]).collect::<Vec<_>>();
        // Typed into first, so that its rows are the rewrite's own.
        let block = text::text_blocks(&doc, 0).unwrap().remove(0);
        text::rewrite_block(&mut doc, 0, 0, Some(&block.reflow_text.replace("mm", "mmm")), &text::BlockStyle::default()).unwrap();
        let before = ends(&doc);
        let block = text::text_blocks(&doc, 0).unwrap().remove(0);
        assert!(!block.reflow_text.contains('\n'), "{block:?}");
        let at = block.reflow_text.find("hhhh").unwrap();
        let range = match underline {
            true => text::RangeStyle { range: at..at + 4, underline: Some(true), ..Default::default() },
            false => text::RangeStyle { range: at..at + 4, color: Some([1.0, 0.0, 0.0]), ..Default::default() },
        };
        text::rewrite_block(&mut doc, 0, 0, Some(&block.reflow_text), &text::BlockStyle { ranges: vec![range], ..Default::default() }).unwrap();
        let after = text::text_blocks(&doc, 0).unwrap().remove(0);
        assert_eq!(after.reflow_text, block.reflow_text);
        assert!(ends(&doc).iter().zip(&before).all(|(a, b)| (a - b).abs() < 0.1), "{:?} {before:?}", ends(&doc));
    }
}

/// A word that typing makes a little too wide for its justified row stays in the row, whose gaps
/// are drawn a little narrower (as a word processor squeezes a justified row's spaces), and the
/// row still ends at the edge. One that is too wide for that goes to the next row.
#[test]
fn a_justified_row_squeezes_its_gaps_a_little_to_keep_its_last_word() {
    const EDGE: f64 = 184.0;
    let source = ["aaaa bbbb cccc dddd eeee", "ffff gggg hhhh iiii jjjj", "kkkk llll mm"];
    let paragraph = || {
        let mut content = String::from("BT /T1 10 Tf");
        for (i, row) in source.iter().enumerate() {
            let tw = if i + 1 < source.len() { 0.5 } else { 0.0 };
            content.push_str(&format!(" {tw} Tw 1 0 0 1 {LEFT} {} Tm ({row}) Tj", 700 - 12 * i));
        }
        content.push_str(" ET");
        page(&content, "/WinAnsiEncoding", 250)
    };
    // One letter more: the row is 115 pt for a room of 112, half a point and a bit over a gap's
    // quarter (0.625 pt) for each of its four gaps.
    let mut doc = paragraph();
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    text::rewrite_block(&mut doc, 0, 0, Some(&block.reflow_text.replace("aaaa", "aaaaa")), &text::BlockStyle::default()).unwrap();
    let rows = row_words(&doc);
    assert_eq!(rows[0].len(), 5, "the first row keeps its five words: {rows:?}");
    let end = rows[0].last().unwrap()[1];
    assert!((end - EDGE).abs() < 0.3, "the first row ends at {end}: {rows:?}");
    assert!(rows[0].windows(2).all(|w| w[1][0] - w[0][1] > 1.7), "no gap is narrower than a word gap reads: {rows:?}");
    assert_eq!(rows.len(), 3, "{rows:?}");

    // Two letters more are too much: the last word goes to the next row.
    let mut doc = paragraph();
    text::rewrite_block(&mut doc, 0, 0, Some(&block.reflow_text.replace("aaaa", "aaaaaa")), &text::BlockStyle::default()).unwrap();
    let rows = row_words(&doc);
    assert_eq!(rows[0].len(), 4, "{rows:?}");
}

/// A line break typed before a space in a justified paragraph (Dokuman's Shift+Enter): the space
/// the new row opens with keeps its own width, however far the row's word gaps are stretched, so
/// the row's first word stands one space in from the edge and the row still ends at the edge.
#[test]
fn the_space_a_justified_row_opens_with_is_not_stretched() {
    const EDGE: f64 = 184.0;
    let source = ["aaaa bbbb cccc dddd eeee", "ffff gggg hhhh iiii jjjj", "kkkk llll mm"];
    let mut content = String::from("BT /T1 10 Tf");
    for (i, row) in source.iter().enumerate() {
        let tw = if i + 1 < source.len() { 0.5 } else { 0.0 };
        content.push_str(&format!(" {tw} Tw 1 0 0 1 {LEFT} {} Tm ({row}) Tj", 700 - 12 * i));
    }
    content.push_str(" ET");
    let mut doc = page(&content, "/WinAnsiEncoding", 250);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    let draft = block.reflow_text.replace(" cccc", "\u{2028} cccc");
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle { push_below: true, list_item: true, ..Default::default() }).unwrap();
    let rows = row_words(&doc);
    assert_eq!(rows[0].len(), 2, "{rows:?}");
    // The row after the break, which a wrap ends: " cccc dddd eeee ffff gggg" (its gaps a little
    // narrower, to keep its fifth word).
    let after = &rows[1];
    assert!((after[0][0] - (LEFT + 2.5)).abs() < 0.05, "its first word starts at {}: {rows:?}", after[0][0]);
    assert!(after.len() == 5 && (after[4][1] - EDGE).abs() < 0.3, "{rows:?}");
}
