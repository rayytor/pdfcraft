//! A colour change leaves every letter where it was: the rows it reaches are drawn with each
//! letter at the place the source drew it (its kerning, word gaps and spacing kept), not laid out
//! again from the font's widths (a lesson book's running header ran 50 % wider; a coloured word's
//! letters moved, and its last one looked misplaced). A word set bold in a stand-in that reaches
//! lower doesn't push the text below down.

use super::*;

/// A page showing `content` with font `/T1`, every glyph half an em wide.
fn page(content: &str) -> Document {
    page_with(content, "")
}

/// [`page`], `/T1` with `descriptor` (a font descriptor's entries) when not empty.
fn page_with(content: &str, descriptor: &str) -> Document {
    let descriptor = if descriptor.is_empty() {
        String::new()
    } else {
        format!(" /FontDescriptor << /Type /FontDescriptor /FontName /ABCDEF+Times {descriptor} >>")
    };
    let widths = vec!["500"; 91].join(" ");
    build(content, &format!("/FirstChar 32 /LastChar 122 /Widths [{widths}] /Encoding /WinAnsiEncoding{descriptor}"), "", Vec::new())
}

/// A page showing `content` with font `/T1` (a TrueType font with `font`'s entries) and
/// `fonts` (more font resources); `more` are objects 6 on.
fn build(content: &str, font: &str, fonts: &str, more: Vec<String>) -> Document {
    let mut objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /T1 5 0 R {fonts} >> >> >>"),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!("<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+Times {font} >>"),
    ];
    objs.extend(more);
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

/// Each letter the page shows and where it starts, in reading order.
fn letters(doc: &Document) -> Vec<(char, i64, i64)> {
    let mut out = Vec::new();
    for line in text::text_lines(doc, 0).unwrap() {
        assert_eq!(line.char_x.len(), line.text.chars().count(), "{line:?}");
        for (c, x) in line.text.chars().zip(&line.char_x) {
            if !c.is_whitespace() {
                out.push((c, (line.baseline()[1] * 100.0).round() as i64, (x * 100.0).round() as i64));
            }
        }
    }
    out.sort_by_key(|l| (-l.1, l.2));
    out
}

fn colour(range: std::ops::Range<usize>) -> text::BlockStyle {
    let range = text::RangeStyle { range, color: Some([1.0, 0.0, 0.0]), ..Default::default() };
    text::BlockStyle { ranges: vec![range], push_below: true, ..Default::default() }
}

/// Kerned and tracked rows: the letters of the row with the coloured word, and of the others,
/// stay where they were, to a hundredth of a point.
#[test]
fn colouring_a_word_keeps_every_letter_in_place() {
    let content = "BT /T1 10 Tf 0.3 Tc 1 0 0 1 72 700 Tm [(Wa) 80 (ter) -900 (flows) 50 (down) -700 (the) -650 (hill,)] TJ \
                   1 0 0 1 72 688 Tm [(and) -800 (then) -700 (it) 30 (stops.)] TJ ET";
    let mut doc = page(content);
    let before = letters(&doc);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    assert_eq!(block.rows.len(), 2, "{block:?}");
    let at = block.reflow_text.find("flows").unwrap();
    text::rewrite_block(&mut doc, 0, 0, Some(&block.reflow_text), &colour(at..at + 5)).unwrap();
    let doc = reopen(&doc);
    assert_eq!(letters(&doc), before);
    let red: Vec<String> = text::text_lines(&doc, 0).unwrap().into_iter().filter(|l| l.color == [1.0, 0.0, 0.0]).map(|l| l.text).collect();
    assert_eq!(red, ["flows"]);
}

/// A heading word set bold in a stand-in that reaches further down than the heading's font
/// (Helvetica-Bold under a font with a shallow descent) has the same rows: the paragraph under
/// it stays.
#[test]
fn a_bold_word_reaching_lower_does_not_push_the_text_below() {
    let content = "BT 0 0 1 rg /T1 15 Tf 1 0 0 1 72 700 Tm (Kenar Esligi) Tj ET BT 0 g /T1 10 Tf 1 0 0 1 72 666 Tm (body text under it) Tj ET";
    let mut doc = page_with(content, "/Flags 34 /Ascent 700 /Descent -100 /CapHeight 700 /ItalicAngle 0 /StemV 80 /FontBBox [0 0 1000 700]");
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 2, "{blocks:?}");
    let body = |doc: &Document| text::text_lines(doc, 0).unwrap().into_iter().find(|l| l.text.contains("body")).map(|l| l.baseline()[1]);
    let before = body(&doc);
    let mut style = colour(6..12);
    style.ranges[0].color = None;
    style.ranges[0].bold = Some(true);
    text::rewrite_block(&mut doc, 0, 0, Some("Kenar Esligi"), &style).unwrap();
    let doc = reopen(&doc);
    assert!(text::text_lines(&doc, 0).unwrap().iter().any(|l| l.bold && l.text == "Esligi"));
    assert_eq!(body(&doc), before);
}

/// Bulleted rows, each a bullet drawn larger and lower than its words, the gap after it read as a
/// space that measures wider than the gap (a third of an em: the symbol font has no space):
/// colouring a word keeps the row whole (its last word wrapped onto a new row) and every letter
/// on its own baseline (the words moved down onto the bullet's).
#[test]
fn colouring_a_word_of_a_bulleted_row_keeps_the_row_and_its_baselines() {
    // `/T2` is a symbol font: CID 1 its bullet (U+F052, which starts no list item), 9 pt wide at
    // 15 pt, and no space; the words start 4.2 pt after the bullet.
    let content = "BT /T2 15 Tf 1 0 0 1 72 698 Tm [<0001> -280] TJ /T1 10 Tf 1 0 0 1 85.2 700 Tm (What happened?) Tj \
                   /T2 15 Tf 1 0 0 1 72 684 Tm [<0001> -280] TJ /T1 10 Tf 1 0 0 1 85.2 686 Tm (When and where did it happen?) Tj ET";
    let widths = vec!["500"; 91].join(" ");
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /S def 1 begincodespacerange <0000> <FFFF> endcodespacerange \
                1 beginbfchar <0001> <F052> endbfchar endcmap CMapName currentdict /CMap defineresource pop end end";
    let mut doc = build(
        content,
        &format!("/FirstChar 32 /LastChar 122 /Widths [{widths}] /Encoding /WinAnsiEncoding"),
        "/T2 6 0 R",
        vec![
            "<< /Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Wingdings /Encoding /Identity-H /DescendantFonts [7 0 R] /ToUnicode 8 0 R >>".into(),
            "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /ABCDEF+Wingdings /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /W [1 [600]] /DW 500 >>".into(),
            format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len()),
        ],
    );
    let before = letters(&doc);
    let blocks = text::text_blocks(&doc, 0).unwrap();
    let index = blocks.iter().position(|b| b.text.contains("where")).unwrap();
    let block = &blocks[index];
    assert_eq!(block.rows.len(), 2, "{blocks:?}");
    let at = block.editor_text.find("where").unwrap();
    text::rewrite_block(&mut doc, 0, index, Some(&block.editor_text), &colour(at..at + 5)).unwrap();
    let doc = reopen(&doc);
    assert_eq!(letters(&doc), before);
    let red: Vec<String> = text::text_lines(&doc, 0).unwrap().into_iter().filter(|l| l.color == [1.0, 0.0, 0.0]).map(|l| l.text).collect();
    assert_eq!(red, ["where"]);
}

/// Rows that open with a tab: the tab's advance is the rewrite's to set, so a row starts at its
/// box's left edge, not at its first letter (a word typed into the row moved its letters right by
/// the tab's width, and the longest row's last word wrapped onto a new row).
#[test]
fn typing_in_a_row_opening_with_a_tab_keeps_its_letters_after_the_tab() {
    // Code 9 is a tab 15 pt wide, the rest of the font half an em.
    let content = "BT /T1 10 Tf 1 0 0 1 72 700 Tm (\\tLack of social relations) Tj \
                   1 0 0 1 72 688 Tm (\\tNot travelling a lot) Tj \
                   1 0 0 1 72 676 Tm (\\tHaving difficulty in asking for help) Tj ET";
    let widths = std::iter::once("1500").chain(std::iter::repeat_n("500", 113)).collect::<Vec<_>>().join(" ");
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /T def 1 begincodespacerange <00> <FF> endcodespacerange \
                2 beginbfrange <09> <09> <0009> <20> <7A> <0020> endbfrange endcmap CMapName currentdict /CMap defineresource pop end end";
    let font = format!("/FirstChar 9 /LastChar 122 /Widths [{widths}] /Encoding /WinAnsiEncoding /ToUnicode 6 0 R");
    let mut doc = build(content, &font, "", vec![format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len())]);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    assert_eq!(block.rows.len(), 3, "{block:?}");
    assert!(block.editor_text.starts_with('\t'), "{block:?}");
    let draft = block.editor_text.replacen("Having", "Having some", 1);
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle { push_below: true, ..Default::default() }).unwrap();
    let doc = reopen(&doc);
    let lines = text::text_lines(&doc, 0).unwrap();
    let row = lines.iter().find(|l| l.text.contains("Having")).expect("the typed row");
    assert_eq!(row.ink.first().map(|w| w[0]), Some(87.0), "{lines:?}");
    let words = |t: &str| t.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(words(&text::text_blocks(&doc, 0).unwrap()[0].editor_text), words(&draft));
}

/// A degree sign drawn raised by its own position (a smaller size, its own `Tm`), not a text rise:
/// a word typed before it moves it along the row, still raised as far above the row's baseline.
#[test]
fn a_mark_drawn_raised_stays_raised_when_the_row_is_rewritten() {
    let content = "BT /T1 10 Tf 1 0 0 1 72 700 Tm (turned through 70) Tj /T1 7 Tf 1 0 0 1 157 704 Tm (o) Tj \
                   /T1 10 Tf 1 0 0 1 162 700 Tm ( about its corner) Tj 1 0 0 1 72 688 Tm (and then it stops.) Tj ET";
    let mut doc = page(content);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    assert_eq!(block.rows.len(), 2, "{block:?}");
    let draft = block.editor_text.replacen("turned", "turned right", 1);
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle { push_below: true, ..Default::default() }).unwrap();
    let doc = reopen(&doc);
    let lines = text::text_lines(&doc, 0).unwrap();
    let mark = lines.iter().find(|l| l.text.trim() == "o").expect("the mark");
    let row = lines.iter().find(|l| l.text.contains("70")).expect("its row");
    assert!((mark.baseline()[1] - row.baseline()[1] - 4.0).abs() < 0.01, "{lines:?}");
    assert!(mark.rect[0] > 157.0 + 20.0, "{lines:?}");
}

/// A list label, its letter, two spaces and a tab in a text object of its own, and the item's text
/// at the tab stop in another: a word typed into the item keeps its first row starting at the tab
/// stop, under which its other rows hang (the spaces were counted twice, inside the tab's gap too).
#[test]
fn typing_into_an_item_after_a_label_with_spaces_and_a_tab_keeps_the_tab_stop() {
    // The tab is a space read as U+0009 (InDesign's way: the font has no tab).
    let content = "BT /T1 12 Tf 1 0 0 1 72 700 Tm (a  ) Tj /Span << /ActualText (\\t) >> BDC ( ) Tj EMC ET \
                   BT /T1 10 Tf 1 0 0 1 100 700 Tm (Listen to the audio and) Tj 1 0 0 1 100 688 Tm (read the passage aloud.) Tj ET";
    let mut doc = page(content);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    assert!(block.editor_text.starts_with("a  \tListen"), "{block:?}");
    let draft = block.editor_text.replacen("Listen", "Listen now", 1);
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle { push_below: true, ..Default::default() }).unwrap();
    let doc = reopen(&doc);
    let lines = text::text_lines(&doc, 0).unwrap();
    let first = lines.iter().find(|l| l.text.contains("Listen")).expect("the first row");
    assert!((first.visible_left() - 100.0).abs() < 0.01, "{lines:?}");
}

/// A ligature, one glyph read as 't' and 'i': colouring a word on its row draws it as that one
/// glyph again, every letter where the source drew it (the two letters drawn apart at the glyph's
/// one place sat on each other: 'charities' read 'charit es').
#[test]
fn colouring_a_word_beside_a_ligature_keeps_the_ligature() {
    // Code 0x80 is the ligature 'ti', as wide as two letters.
    let content = "BT /T1 10 Tf 1 0 0 1 72 700 Tm (Also, chari\\200es support people) Tj 1 0 0 1 72 688 Tm (and then it stops.) Tj ET";
    let widths = std::iter::repeat_n("500", 96).chain(std::iter::once("1000")).collect::<Vec<_>>().join(" ");
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /T def 1 begincodespacerange <00> <FF> endcodespacerange \
                1 beginbfrange <20> <7F> <0020> endbfrange 1 beginbfchar <80> <00740069> endbfchar endcmap CMapName currentdict /CMap defineresource pop end end";
    let font = format!("/FirstChar 32 /LastChar 128 /Widths [{widths}] /Encoding /WinAnsiEncoding /ToUnicode 6 0 R");
    let mut doc = build(content, &font, "", vec![format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len())]);
    let before = letters(&doc);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    assert!(block.editor_text.contains("charities"), "{block:?}");
    let at = block.editor_text.find("support").unwrap();
    text::rewrite_block(&mut doc, 0, 0, Some(&block.editor_text), &colour(at..at + 7)).unwrap();
    let doc = reopen(&doc);
    assert_eq!(letters(&doc), before);
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert!(blocks[0].editor_text.contains("charities"), "{blocks:?}");
}

/// A kerned row ending in the hyphen of a split word, drawn squeezed by its matrix (narrower than
/// it is tall): colouring the split word keeps every letter, the hyphen too, where the source drew it
/// (the row was laid out again, and positions taken along x by the matrix's height drifted).
#[test]
fn colouring_a_hyphenated_word_of_a_squeezed_row_keeps_every_letter() {
    let content =
        "BT /T1 1 Tf 9.9 0 0 10 72 700 Tm [(Man) 60 (tik ) -50 (akil) 40 ( yu) -30 (rut-)] TJ 9.9 0 0 10 72 688 Tm (meyi bilir ve sever.) Tj ET";
    let mut doc = page(content);
    let before = letters(&doc);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    assert_eq!(block.editor_text, "Mantik akil yurut-\nmeyi bilir ve sever.", "{block:?}");
    let at = block.reflow_text.find("yurutmeyi").unwrap();
    text::rewrite_block(&mut doc, 0, 0, Some(&block.reflow_text), &colour(at..at + 9)).unwrap();
    let doc = reopen(&doc);
    // To a fiftieth of a point: kerning under half a thousandth of an em is not drawn.
    let after = letters(&doc);
    assert_eq!(after.len(), before.len(), "{after:?}");
    assert!(after.iter().zip(&before).all(|(a, b)| a.0 == b.0 && a.1 == b.1 && (a.2 - b.2).abs() <= 2), "{after:?}\n{before:?}");
}

/// A row with the sign U+FB01 (as TeX writes "fi") that ends in the hyphen of a split word: a
/// draft that spells the sign as its two letters (Dokuman's does) is still the source's text, so
/// the row keeps its wrap and its hyphen when a later word is coloured. The hyphen was lost, and
/// the paragraph was read as two, one before and one after it.
#[test]
fn colouring_past_a_spelled_out_ligature_keeps_a_split_words_hyphen() {
    let content = "BT /T1 10 Tf 1 0 0 1 72 700 Tm (a dif\\200cult thing to com-) Tj 1 0 0 1 72 688 Tm (pile than the \\200rst and) Tj \
                   1 0 0 1 72 676 Tm (last one of them.) Tj ET";
    let widths = std::iter::repeat_n("500", 96).chain(std::iter::once("1000")).collect::<Vec<_>>().join(" ");
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /T def 1 begincodespacerange <00> <FF> endcodespacerange \
                1 beginbfrange <20> <7F> <0020> endbfrange 1 beginbfchar <80> <FB01> endbfchar endcmap CMapName currentdict /CMap defineresource pop end end";
    let font = format!("/FirstChar 32 /LastChar 128 /Widths [{widths}] /Encoding /WinAnsiEncoding /ToUnicode 6 0 R");
    let mut doc = build(content, &font, "", vec![format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len())]);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    assert_eq!(block.reflow_text, "a dif\u{FB01}cult thing to compile than the \u{FB01}rst and last one of them.", "{block:?}");
    let draft = block.reflow_text.replace('\u{FB01}', "fi");
    let at = draft.find("first").unwrap();
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &colour(at..at + 5)).unwrap();
    let doc = reopen(&doc);
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    assert_eq!(blocks[0].reflow_text.replace('\u{FB01}', "fi"), draft, "{blocks:?}");
    assert_eq!(
        blocks[0].editor_text.replace('\u{FB01}', "fi"),
        "a difficult thing to com-\npile than the first and\nlast one of them.",
        "{blocks:?}"
    );
}

/// Rows drawn at slightly different widths (`Tz`, as pdfTeX sets them): typing in front brings
/// the two halves of a split word onto one row, each in its own row's width, and the paragraph is
/// read again as one (it was read as two, the second from the word's second half on).
#[test]
fn a_split_word_joined_from_rows_of_two_widths_stays_in_one_paragraph() {
    let content = "BT /T1 10 Tf 99.5 Tz 1 0 0 1 72 700 Tm (some long thing to com-) Tj 100 Tz 1 0 0 1 72 688 Tm (pile than all the others) Tj \
                   1 0 0 1 72 676 Tm (last one of them.) Tj ET";
    let mut doc = page(content);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    let at = block.reflow_text.find("others").unwrap();
    text::rewrite_block(&mut doc, 0, 0, Some(&block.reflow_text), &colour(at..at + 6)).unwrap();
    let mut doc = reopen(&doc);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    let draft = format!("New words. {}", block.reflow_text);
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &BlockStyle::default()).unwrap();
    let doc = reopen(&doc);
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    assert_eq!(blocks[0].reflow_text, draft, "{blocks:?}");
}

/// A numbered item drawn as InDesign draws one: '3.' and two tabs (spaces read as U+0009) in a
/// text object of their own, the text at the tab stop, and a second row opening with a tab.
/// Colouring a word keeps every letter where it was: the two tabs share their gap (each was given
/// all of it), and the second row keeps its tab (it was trimmed off as the end of the first row,
/// which ends with a tab too).
#[test]
fn colouring_a_word_of_an_item_with_tabs_keeps_its_letters() {
    let tab = "/Span << /ActualText (\\t) >> BDC ( ) Tj EMC";
    let content = format!(
        "BT /T1 10 Tf 1 0 0 1 72 700 Tm (3.) Tj {tab} {tab} ET \
         BT /T1 10 Tf 1 0 0 1 100 700 Tm (After a series of tests she got the job at ) Tj {tab} ET \
         BT /T1 10 Tf 1 0 0 1 86 688 Tm {tab} 1 0 0 1 100 688 Tm (Loma Restaurant.) Tj ET"
    );
    let mut doc = page(&content);
    let before = letters(&doc);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    assert_eq!(block.editor_text, "3.\t\tAfter a series of tests she got the job at \t\n\tLoma Restaurant.", "{block:?}");
    let at = block.reflow_text.find("series").unwrap();
    text::rewrite_block(&mut doc, 0, 0, Some(&block.reflow_text), &colour(at..at + 6)).unwrap();
    let doc = reopen(&doc);
    assert_eq!(letters(&doc), before);
}

/// A row opening with a space the source drew as a wide gap (an item's first word sits in it,
/// drawn apart): a word typed into the row keeps its first letter where it was, not a space's
/// width from the row's left edge, on top of that word.
#[test]
fn typing_in_a_row_opening_with_a_wide_space_keeps_its_first_letter() {
    let content = "BT /T1 10 Tf 1 0 0 1 72 700 Tm [( ) -2500 (alpha beta gamma)] TJ \
                   1 0 0 1 72 688 Tm (delta epsilon zeta eta theta iota kappa.) Tj ET";
    let mut doc = page(content);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    assert!(block.editor_text.starts_with(" alpha"), "{block:?}");
    let first = |doc: &Document| text::text_lines(doc, 0).unwrap().into_iter().find(|l| l.text.contains("alpha")).map(|l| l.visible_left());
    let before = first(&doc).unwrap();
    assert!((before - 102.0).abs() < 0.01, "{before}");
    let draft = block.editor_text.replacen("beta", "very beta", 1);
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle { push_below: true, ..Default::default() }).unwrap();
    let doc = reopen(&doc);
    assert_eq!(first(&doc).map(|x| (x * 100.0).round()), Some(10200.0), "{:?}", text::text_lines(&doc, 0).unwrap());
}

/// A bullet drawn a point higher than its row's words (its own font sets it there): words typed
/// into the first row push its last word down to the second row, on the second row's baseline,
/// not a point lower as the first row's words were below the bullet.
#[test]
fn a_word_wrapped_from_a_row_with_a_raised_bullet_sits_on_the_next_rows_baseline() {
    let content = "BT /T1 7 Tf 1 0 0 1 72 701 Tm (o) Tj /T1 10 Tf 1 0 0 1 80 700 Tm (We validate our tracing techniques in) Tj \
                   1 0 0 1 80 688 Tm (an implementation based on the engine.) Tj ET";
    let mut doc = page(content);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    assert_eq!(block.rows.len(), 2, "{block:?}");
    let draft = block.editor_text.replacen("validate", "validate all of", 1);
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle { push_below: true, ..Default::default() }).unwrap();
    let doc = reopen(&doc);
    let lines = text::text_lines(&doc, 0).unwrap();
    let bullet = lines.iter().find(|l| l.text.trim() == "o").expect("the bullet");
    assert!((bullet.baseline()[1] - 701.0).abs() < 0.01, "{lines:?}");
    // The rows below the first keep the source's 12 pt step from the words' baseline.
    for l in lines.iter().filter(|l| l.baseline()[1] < 695.0) {
        let below = 700.0 - l.baseline()[1];
        assert!((below / 12.0 - (below / 12.0).round()).abs() < 0.001, "{lines:?}");
    }
    let words = |t: &str| t.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(words(&text::text_blocks(&doc, 0).unwrap()[0].editor_text), words(&draft));
}

/// A list item: its label "a" at x 300 opens the first row, its text starts at 317.5 on every row
/// and ends ragged (502.5, 507.5, 497.5). Its rows happen to centre near its middle, but rows
/// sharing one left edge are not centred: typed into, the rows still start at 317.5 and none runs
/// past the item's right edge.
#[test]
fn typing_in_a_labelled_item_whose_rows_centre_by_chance_keeps_them_left_aligned() {
    let content = "BT /T1 12 Tf 1 0 0 1 300 700 Tm (a) Tj /T1 10 Tf 1 0 0 1 317.5 700 Tm (aaaa bbbb cccc dddd eeee ffff gggg hh) Tj \
                   1 0 0 1 317.5 688 Tm (iiii jjjj kkkk llll mmmm nnnn oooo ppp) Tj \
                   1 0 0 1 317.5 676 Tm (qqqq rrrr ssss tttt uuuu vvvv wwwww.) Tj ET";
    let mut doc = page(content);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    assert_eq!(block.rows.len(), 3, "{block:?}");
    let draft = block.editor_text.replacen("kkkk", "kkkk xx", 1);
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle { push_below: true, ..Default::default() }).unwrap();
    let doc = reopen(&doc);
    let lines = text::text_lines(&doc, 0).unwrap();
    let mut starts: std::collections::BTreeMap<i64, f64> = std::collections::BTreeMap::new();
    for l in lines.iter().filter(|l| l.text.trim() != "a" && !l.text.trim().is_empty()) {
        let y = (l.baseline()[1] * 10.0).round() as i64;
        let left = starts.entry(y).or_insert(f64::INFINITY);
        *left = left.min(l.visible_left());
        assert!(l.rect[2] <= 508.0 + 0.5, "{lines:?}");
    }
    assert!(starts.len() >= 3, "{lines:?}");
    assert!(starts.values().all(|x| (x - 317.5).abs() < 0.01), "{starts:?} {lines:?}");
}

/// Bold on the four-letter words at `starts` of the paragraph's reflow text.
fn bold(starts: &[usize]) -> text::BlockStyle {
    let ranges = starts.iter().map(|at| text::RangeStyle { bold: Some(true), color: None, ..colour(*at..at + 4).ranges.remove(0) }).collect();
    text::BlockStyle { ranges, push_below: true, ..Default::default() }
}

/// Each row's words, top row first.
fn row_texts(doc: &Document) -> Vec<String> {
    let mut rows: std::collections::BTreeMap<i64, Vec<(f64, String)>> = std::collections::BTreeMap::new();
    for l in text::text_lines(doc, 0).unwrap() {
        rows.entry(-(l.baseline()[1] * 10.0).round() as i64).or_default().push((l.rect[0], l.text.trim().to_owned()));
    }
    rows.into_values()
        .map(|mut parts| {
            parts.sort_by(|a, b| a.0.total_cmp(&b.0));
            parts.into_iter().map(|p| p.1).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ")
        })
        .collect()
}

/// A ragged paragraph whose first row ends short of the widest: "ee" would fit on it, but the
/// source wrapped before it. A word made bold in the third row leaves the rows above it, and the
/// rows after it, wrapped where they were.
#[test]
fn a_word_made_bold_leaves_the_other_rows_wrapped_as_they_were() {
    let content = "BT /T1 10 Tf 1 0 0 1 72 700 Tm (aaaa bbbb cccc dddd) Tj 1 0 0 1 72 688 Tm (ee ffff gggg hhhh iiii) Tj \
                   1 0 0 1 72 676 Tm (jjjj kkkk llll mmm) Tj 1 0 0 1 72 664 Tm (nnnn oooo pppp rr) Tj 1 0 0 1 72 652 Tm (qqqqqq) Tj ET";
    let mut doc = page(content);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    assert!(!block.reflow_text.contains('\n'), "{block:?}");
    let before = row_texts(&doc);
    let at = block.reflow_text.find("kkkk").unwrap();
    text::rewrite_block(&mut doc, 0, 0, Some(&block.reflow_text), &bold(&[at])).unwrap();
    let doc = reopen(&doc);
    assert_eq!(row_texts(&doc), before);
}

/// Bold on a word of the second row and of the fourth: the third row, untouched between them,
/// is read in its place, the paragraph still one with its words in order.
#[test]
fn a_row_between_two_rewritten_rows_stays_in_reading_order() {
    let content = "BT /T1 10 Tf 1 0 0 1 72 700 Tm (aaaa bbbb cccc dddd) Tj 1 0 0 1 72 688 Tm (ee ffff gggg hhhh iiii) Tj \
                   1 0 0 1 72 676 Tm (jjjj kkkk llll mmm) Tj 1 0 0 1 72 664 Tm (nnnn oooo pppp rr) Tj 1 0 0 1 72 652 Tm (qqqqqq) Tj ET";
    let mut doc = page(content);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    let (f, n) = (block.reflow_text.find("ffff").unwrap(), block.reflow_text.find("oooo").unwrap());
    text::rewrite_block(&mut doc, 0, 0, Some(&block.reflow_text), &bold(&[f, n])).unwrap();
    let doc = reopen(&doc);
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "{:?}", blocks.iter().map(|b| &b.reflow_text).collect::<Vec<_>>());
    assert_eq!(blocks[0].reflow_text.split_whitespace().collect::<Vec<_>>(), block.reflow_text.split_whitespace().collect::<Vec<_>>());
}

/// A question's last row ends at its question mark, well short of the edge, and the data under
/// it opens the next row; a minus sign drawn as a short bar stands just after the question's
/// row. The stroke is no picture the text flows around: the question's row still ends the
/// sentence's line, so typing in the question does not pull the data up onto it.
#[test]
fn a_short_bar_beside_a_short_row_does_not_make_it_a_wrap() {
    let content = "BT /T1 10 Tf 1 0 0 1 72 700 Tm (aaaa bbbb cccc dddd eeee ffff) Tj 1 0 0 1 72 688 Tm (gggg hhhh iiii jjjj kkkk llll) Tj \
                   1 0 0 1 72 676 Tm (mmmm nnnn?) Tj 1 0 0 1 72 664 Tm (\\(Oo = 24 g/mol\\)) Tj ET 130 669.5 5 1 re f";
    let doc = page(content);
    let blocks = text::text_blocks(&doc, 0).unwrap();
    let block = blocks.iter().find(|b| b.reflow_text.contains("nnnn?")).expect("the question");
    assert!(block.reflow_text.contains("nnnn?\n(Oo"), "{:?}", block.reflow_text);
}

/// A page whose font `/T1` shows "θ" with two glyphs, codes 128 and 129 (in an InDesign physics
/// book ϑ, the symbol for speed, and θ, the one for an angle, both read "θ"); `content` draws it.
fn two_thetas(content: &str) -> Document {
    let widths = vec!["500"; 98].join(" ");
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /T def 1 begincodespacerange <00> <FF> endcodespacerange \
                1 beginbfrange <20> <7A> <0020> endbfrange 2 beginbfchar <80> <03B8> <81> <03B8> endbfchar \
                endcmap CMapName currentdict /CMap defineresource pop end end";
    let font = format!("/FirstChar 32 /LastChar 129 /Widths [{widths}] /Encoding /WinAnsiEncoding /ToUnicode 6 0 R");
    build(content, &font, "", vec![format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len())])
}

/// The code each "θ" of the page is drawn with, in reading order.
fn theta_codes(doc: &Document) -> Vec<u32> {
    let mut lines = text::text_lines(doc, 0).unwrap();
    lines.sort_by(|a, b| b.baseline()[1].total_cmp(&a.baseline()[1]).then(a.rect[0].total_cmp(&b.rect[0])));
    let mut out = Vec::new();
    for line in lines {
        assert_eq!(line.char_code.len(), line.text.chars().count(), "{line:?}");
        out.extend(line.text.chars().zip(&line.char_code).filter(|(c, _)| *c == 'θ').map(|(_, code)| *code));
    }
    out
}

/// A word typed into a paragraph leaves each letter it did not touch in the glyph the page drew
/// it with, in the rows it writes again too: of two glyphs that read as one character, the
/// second is not redrawn as the first. A typed "θ" takes the first, as before.
#[test]
fn typing_keeps_the_glyph_of_each_letter_it_leaves_alone() {
    // One row in one style (the single-style rewrite), and a paragraph with a word in a smaller
    // size (the mixed-style one).
    let plain = "BT /T1 10 Tf 1 0 0 1 72 700 Tm (the speed \\201 and the angle \\200 of it and its speed \\201 again.) Tj ET";
    let mixed = "BT /T1 10 Tf 1 0 0 1 72 700 Tm (the speed \\201 and the ) Tj /T1 8 Tf (angle) Tj /T1 10 Tf ( \\200 of it) Tj \
                 1 0 0 1 72 688 Tm (and its speed \\201 again.) Tj ET";
    // A space drawn in a span that says what it reads as, as InDesign draws each one: the
    // letters around it still have their codes.
    let spanned = "BT /T1 10 Tf 1 0 0 1 72 700 Tm (the speed \\201 and the) Tj /Span <</ActualText <FEFF0020>>> BDC ( ) Tj EMC \
                   (angle \\200 of it and its speed \\201 again.) Tj ET";
    for content in [plain, mixed, spanned] {
        let mut doc = two_thetas(content);
        assert_eq!(theta_codes(&doc), [129, 128, 129], "{content}");
        let block = text::text_blocks(&doc, 0).unwrap().remove(0);
        let draft = block.editor_text.replacen("the speed", "the very great θ speed", 1);
        text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle { push_below: true, ..Default::default() }).unwrap();
        let doc = reopen(&doc);
        let words = |t: &str| t.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(words(&text::text_blocks(&doc, 0).unwrap()[0].editor_text), words(&draft), "{content}");
        assert_eq!(theta_codes(&doc), [128, 129, 128, 129], "{content}");
    }
}

/// A page with a small mark drawn over the letter "k" by its own position (in an InDesign physics
/// book, the arrow of a vector over its symbol): "k" starts at 127 and is 5 wide, the mark is 3
/// wide and starts at 128, 6.5 above the row's baseline.
fn marked_letter() -> Document {
    page(
        "BT /T1 10 Tf 1 0 0 1 72 700 Tm (the speed \\(k) Tj /T1 6 Tf 1 0 0 1 128 706.5 Tm (^) Tj \
         /T1 10 Tf 1 0 0 1 132 700 Tm (\\) of it is large) Tj 1 0 0 1 72 688 Tm (and then it stops there.) Tj ET",
    )
}

/// Where the page draws `c` (the first one): hundredths of a point, x then y.
fn place_of(doc: &Document, c: char) -> (i64, i64) {
    letters(doc).into_iter().find(|l| l.0 == c).map(|l| (l.2, l.1)).unwrap_or_else(|| panic!("no {c:?} on the page"))
}

/// A mark drawn over a letter is part of that letter's paragraph, which it no longer cuts in
/// three, and a word typed before it moves the letter and its mark together: the mark stays
/// where it was over the letter, and the text after it follows the letter, not the mark.
#[test]
fn a_mark_drawn_over_a_letter_stays_over_it_when_a_word_is_typed_before_it() {
    let mut doc = marked_letter();
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    let block = &blocks[0];
    assert_eq!(block.editor_text, "the speed (k^) of it is large\nand then it stops there.");
    let draft = block.editor_text.replacen("the speed", "the very great speed", 1);
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle { push_below: true, ..Default::default() }).unwrap();
    let doc = reopen(&doc);
    let (v, mark, after) = (place_of(&doc, 'k'), place_of(&doc, '^'), place_of(&doc, ')'));
    assert_eq!(v, (12700 + 11 * 500, 70000), "eleven letters further along the row");
    assert_eq!((mark.0 - v.0, mark.1 - v.1), (100, 650), "the mark over its letter as before");
    assert_eq!((after.0 - v.0, after.1 - v.1), (500, 0), "the text after it right behind the letter");
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    let words = |t: &str| t.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(words(&blocks[0].editor_text), words(&draft));
}

/// The letter and its mark wrap to the next row together, and a letter typed right behind the
/// mark is a letter of the row, not another mark: as large as the row's and on its baseline.
#[test]
fn a_mark_drawn_over_a_letter_wraps_with_it_and_typed_text_behind_it_is_the_rows() {
    let mut doc = marked_letter();
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    let draft = block.editor_text.replacen("(k^)", "(k^x)", 1);
    // Twelve letters to a row: the letter with the mark opens the second.
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle { push_below: true, width: Some(60.0), ..Default::default() }).unwrap();
    let doc = reopen(&doc);
    let (v, mark, typed) = (place_of(&doc, 'k'), place_of(&doc, '^'), place_of(&doc, 'x'));
    assert!(v.1 < 70000, "the letter is on a lower row: {v:?}");
    assert_eq!((mark.0 - v.0, mark.1 - v.1), (100, 650));
    assert_eq!((typed.0 - v.0, typed.1 - v.1), (500, 0));
    let lines = text::text_lines(&doc, 0).unwrap();
    let typed = lines.iter().find(|l| l.text.contains('x')).expect("the typed letter");
    assert!((typed.size - 10.0).abs() < 0.01, "{typed:?}");
}

/// Colouring the words around the mark leaves every letter, and the mark, where it was.
#[test]
fn colouring_a_word_with_a_mark_over_a_letter_keeps_the_mark() {
    let mut doc = marked_letter();
    let before = letters(&doc);
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    let at = block.reflow_text.find("(k^)").unwrap();
    text::rewrite_block(&mut doc, 0, 0, Some(&block.reflow_text), &colour(at..at + 4)).unwrap();
    let doc = reopen(&doc);
    assert_eq!(letters(&doc), before);
    assert_eq!(text::text_blocks(&doc, 0).unwrap().len(), 1);
}

/// InDesign sets a symbol and the space after it in one run, and the mark over the symbol after
/// both: the mark is still that letter's. The row is not parted between the space and the mark,
/// and no second space is read after the mark.
#[test]
fn a_mark_over_a_letter_that_a_space_follows_stays_with_the_letter() {
    // "k" starts at 122 and its space at 127; the mark is over the "k", from 123 to 126.
    let content = "BT /T1 10 Tf 1 0 0 1 72 700 Tm (the speed k ) Tj /T1 6 Tf 1 0 0 1 123 706.5 Tm (^) Tj \
                   /T1 10 Tf 1 0 0 1 132 700 Tm (of it is large) Tj 1 0 0 1 72 688 Tm (and then it stops there.) Tj ET";
    let mut doc = page(content);
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    assert_eq!(blocks[0].editor_text, "the speed k ^of it is large\nand then it stops there.");
    // Twelve letters to a row: "the speed k " fills the first, where "^of" has no room.
    let style = text::BlockStyle { push_below: true, width: Some(60.0), ..Default::default() };
    text::rewrite_block(&mut doc, 0, 0, Some(&blocks[0].editor_text.replacen("large", "larger", 1)), &style).unwrap();
    let doc = reopen(&doc);
    let (k, mark, after) = (place_of(&doc, 'k'), place_of(&doc, '^'), place_of(&doc, 'o'));
    assert_eq!(k, (7200, 68800), "the letter opens the second row");
    assert_eq!((mark.0 - k.0, mark.1 - k.1), (100, 650));
    assert_eq!((after.0 - k.0, after.1 - k.1), (1000, 0));
}

/// A font without a space glyph (InDesign's subsets) has its spaces drawn by the run beside
/// them. The space behind a mark over a letter is not the mark's to draw: the mark takes no
/// room in the row, and the space would take none either.
#[test]
fn the_space_behind_a_mark_over_a_letter_keeps_its_width_in_a_font_without_a_space() {
    // "k" is at 122 to 127 and the mark over it; "of" starts a space further, at 132.
    let content = "BT /T1 10 Tf 1 0 0 1 72 700 Tm [(the) -500 (speed) -500 (k)] TJ /T1 6 Tf 1 0 0 1 123 706.5 Tm (^) Tj \
                   /T1 10 Tf 1 0 0 1 132 700 Tm [(of) -500 (it) -500 (is) -500 (large)] TJ ET";
    let widths = vec!["500"; 90].join(" ");
    let mut doc = build(content, &format!("/FirstChar 33 /LastChar 122 /Widths [{widths}] /Encoding /WinAnsiEncoding"), "", Vec::new());
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    assert_eq!(blocks[0].editor_text, "the speed k^ of it is large");
    let style = text::BlockStyle { push_below: true, ..Default::default() };
    text::rewrite_block(&mut doc, 0, 0, Some("the speed k^ of it is larger"), &style).unwrap();
    let doc = reopen(&doc);
    let (k, mark, after) = (place_of(&doc, 'k'), place_of(&doc, '^'), place_of(&doc, 'o'));
    assert_eq!((mark.0 - k.0, mark.1 - k.1), (100, 650));
    assert_eq!((after.0 - k.0, after.1 - k.1), (1000, 0), "the letter, a space, then the next word");
}

/// A subscript set a hair back under the letter before it (InDesign: the letter's run ends
/// with its letter spacing, and the subscript starts where the letter itself does) is on that
/// letter's row, as one that starts exactly behind it is. It no longer cuts the paragraph in two.
#[test]
fn a_subscript_set_a_hair_back_under_its_letter_is_on_the_letters_row() {
    for start in ["127", "126.9"] {
        // "the force F" ends at 127; "net" is small and 2 pt lower.
        let content = format!(
            "BT /T1 10 Tf 1 0 0 1 72 700 Tm (the force F) Tj /T1 6 Tf 1 0 0 1 {start} 698 Tm (net) Tj \
             /T1 10 Tf 1 0 0 1 136 700 Tm ( = m a is the law) Tj 1 0 0 1 72 688 Tm (and then it stops there.) Tj ET"
        );
        let blocks = text::text_blocks(&page(&content), 0).unwrap();
        assert_eq!(blocks.len(), 1, "{start}: {blocks:?}");
        assert_eq!(blocks[0].editor_text, "the force Fnet = m a is the law\nand then it stops there.", "{start}");
    }
}

/// A dialogue drawn as one paragraph: each turn opens with the speaker's name and a tab, and the
/// rows a wrap began open with a tab that takes them under the turn's text (a lesson book's
/// "Lata:⇥Hi, Eric. …", whose next row is "⇥programme tonight …"). The tabs at a wrap are no part
/// of the text, and a word typed into a turn leaves its wrapped rows under its text, not at the
/// paragraph's edge, and the next turn at the edge, all one paragraph still.
#[test]
fn a_dialogue_whose_wrapped_rows_open_with_a_tab_keeps_them_under_the_text() {
    // Code 9 is a tab 15 pt wide, the rest of the font half an em; the turns' text starts at 102.
    let content = "BT /T1 10 Tf 1 0 0 1 72 700 Tm (Lata:\\tHi Eric, guess what, I am going to be on the radio show) Tj \
                   1 0 0 1 72 688 Tm (\\t) Tj 1 0 0 1 102 688 Tm (tonight to talk about it.) Tj \
                   1 0 0 1 72 676 Tm (Eric:\\tWow, so proud of you!) Tj ET";
    let widths = std::iter::once("1500").chain(std::iter::repeat_n("500", 113)).collect::<Vec<_>>().join(" ");
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /T def 1 begincodespacerange <00> <FF> endcodespacerange \
                2 beginbfrange <09> <09> <0009> <20> <7A> <0020> endbfrange endcmap CMapName currentdict /CMap defineresource pop end end";
    let font = format!("/FirstChar 9 /LastChar 122 /Widths [{widths}] /Encoding /WinAnsiEncoding /ToUnicode 6 0 R");
    let mut doc = build(content, &font, "", vec![format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len())]);
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    let block = &blocks[0];
    assert_eq!(
        block.reflow_text,
        "Lata:\tHi Eric, guess what, I am going to be on the radio show tonight to talk about it.\nEric:\tWow, so proud of you!"
    );
    let draft = block.reflow_text.replacen("guess what", "guess what now", 1);
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle { push_below: true, list_item: true, ..Default::default() }).unwrap();
    let doc = reopen(&doc);
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.iter().map(|b| b.reflow_text.as_str()).collect::<Vec<_>>(), [draft.as_str()]);
    let lines = text::text_lines(&doc, 0).unwrap();
    let starts: Vec<f64> = blocks[0].rows.iter().map(|row| lines[row[0]].rect[0]).collect();
    assert_eq!(starts.len(), 3, "{lines:?}");
    assert!((starts[1] - 102.0).abs() < 0.5 && starts[2] == 72.0, "{starts:?}");
}

/// Lines pasted into a paragraph that ends with a line of its own set in with spaces (a
/// signature, its spaces drawn wide): the pasted line's wrapped rows start at the paragraph's left edge, as its other
/// wrapped rows do, and the signature stays where it stood. The rows the source didn't have took
/// the start of its last row, the signature's, and stood in a narrow column under it; and the
/// signature, a line after the pasted line end, took the indent of the paragraph's first row
/// (Dokuman: the last paragraph of the address on page 5 of a Turkish book).
#[test]
fn pasted_lines_wrap_at_the_left_edge_and_leave_the_signature_line_where_it_stood() {
    let content = "BT /T1 10 Tf 12 TL 1 0 0 1 100 700 Tm (This paragraph opens with an indent and it runs on) Tj \
                   1 0 0 1 72 688 Tm (to the right edge of the column where it wraps to a new) Tj \
                   1 0 0 1 72 676 Tm (row that ends short.) Tj \
                   1 0 0 1 72 664 Tm 3 Tw (                    Signature) Tj ET";
    let mut doc = page(content);
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    assert_eq!(
        blocks[0].reflow_text,
        "This paragraph opens with an indent and it runs on to the right edge of the column where it wraps to a new row that ends short.\n                    Signature"
    );
    let signature = |doc: &Document| {
        let line = text::text_lines(doc, 0).unwrap().into_iter().find(|l| l.text.contains("Signature")).unwrap();
        line.text.chars().zip(&line.char_x).find(|(c, _)| *c == 'S').map(|(_, x)| *x).unwrap()
    };
    assert!((signature(&doc) - 232.0).abs() < 0.5, "{}", signature(&doc));
    let pasted = "short. Pasted words go here.\nAnd a pasted line that runs on for more than one row of the paragraph it is put in.";
    let draft = blocks[0].reflow_text.replacen("short.", pasted, 1);
    let style = text::BlockStyle { push_below: true, paragraphs: true, list_item: true, ..Default::default() };
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &style).unwrap();
    let doc = reopen(&doc);
    let lines = text::text_lines(&doc, 0).unwrap();
    let opening = lines.iter().find(|l| l.text.starts_with("And a pasted")).unwrap_or_else(|| panic!("{lines:?}"));
    let wrapped: Vec<&text::TextLine> =
        lines.iter().filter(|l| l.baseline()[1] < opening.baseline()[1] - 1.0 && !l.text.contains("Signature")).collect();
    assert!(!wrapped.is_empty() && wrapped.iter().all(|l| (l.rect[0] - 72.0).abs() < 0.5), "{wrapped:?}");
    assert!((signature(&doc) - 232.0).abs() < 0.5, "the signature's letters start at {}", signature(&doc));
}

/// A page with one list item as Google Docs writes it: every word a text object of its own, a
/// zero-width space (code 0x80) after the number's point, and the item's text 8 pt after it with no
/// space drawn between. The engine reads the row as one run, "5.\u{200B} Packing".
fn google_docs_item() -> Document {
    google_docs_list_item("5.", 82.0, "Packing")
}

/// [`google_docs_item`] with the number `number`, which ends at `end`, and the text `text`: the
/// text starts at 90, whatever the number's width.
fn google_docs_list_item(number: &str, end: f64, text: &str) -> Document {
    let word = |x: f64, text: &str| format!("BT /T1 10 Tf 1 0 0 1 {x} 700 Tm ({text}) Tj ET ");
    let content = [word(72.0, number), word(end, "\\200"), word(90.0, text)].concat();
    let widths = std::iter::repeat_n("500", 96).chain(std::iter::once("0")).collect::<Vec<_>>().join(" ");
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /T def 1 begincodespacerange <00> <FF> endcodespacerange \
                1 beginbfrange <20> <7F> <0020> endbfrange 1 beginbfchar <80> <200B> endbfchar endcmap CMapName currentdict /CMap defineresource pop end end";
    let font = format!("/FirstChar 32 /LastChar 128 /Widths [{widths}] /Encoding /WinAnsiEncoding /ToUnicode 6 0 R");
    build(content.trim_end(), &font, "", vec![format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len())])
}

/// Where the letters of `word` start on each row that has it, with the row's baseline.
fn word_starts(doc: &Document, word: &str) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    for line in text::text_lines(doc, 0).unwrap() {
        if let Some(at) = line.text.find(word) {
            let x = line.char_x[line.text[..at].chars().count()];
            out.push(((x * 10.0).round() / 10.0, (line.baseline()[1] * 10.0).round() / 10.0));
        }
    }
    out
}

/// The gap after a Google Docs list number is kept when a letter is typed into the item: the gap
/// is not made of spaces but of where the text was placed, and the row drawn anew from its number
/// on had the text a space after the number (5.7 pt to the left in a Google Docs table).
#[test]
fn typing_in_a_google_docs_list_item_keeps_the_gap_after_its_number() {
    let mut doc = google_docs_item();
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    assert_eq!(block.editor_text.trim_end(), "5.\u{200B} Packing", "{block:?}");
    assert_eq!(word_starts(&doc, "Packing"), [(90.0, 700.0)]);
    let draft = block.editor_text.replacen("Packing", "Packings", 1);
    // As Dokuman sends a typed letter.
    let typed = || text::BlockStyle { push_below: true, ids: true, paragraphs: true, list_item: true, ..Default::default() };
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &typed()).unwrap();
    let doc = reopen(&doc);
    assert_eq!(word_starts(&doc, "Packings"), [(90.0, 700.0)]);
    assert_eq!(word_starts(&doc, "5."), [(72.0, 700.0)]);
    // Typed into once more, now that the number and the text are two runs.
    let mut doc = doc;
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    let draft = block.editor_text.replacen("Packings", "Packing", 1);
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &typed()).unwrap();
    let doc = reopen(&doc);
    assert_eq!(word_starts(&doc, "Packing"), [(90.0, 700.0)]);
    assert_eq!(text::text_blocks(&doc, 0).unwrap().len(), 1);
}

/// Enter inside a Google Docs list item: the new item's number stands under the first one's, its
/// text under the first one's text, one row below (the number "6." is one the source has no row
/// of, so it is set like the item's own).
#[test]
fn a_new_item_of_a_google_docs_list_stands_like_the_item_it_was_split_from() {
    let mut doc = google_docs_item();
    let block = text::text_blocks(&doc, 0).unwrap().remove(0);
    let draft = block.editor_text.replacen("Packing", "Pa\n6.\u{200B} cking", 1);
    let style = text::BlockStyle { push_below: true, paragraphs: true, list_item: true, ..Default::default() };
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &style).unwrap();
    let doc = reopen(&doc);
    assert_eq!(word_starts(&doc, "Pa"), [(90.0, 700.0)]);
    assert_eq!(word_starts(&doc, "cking"), [(90.0, 688.0)]);
    assert_eq!(word_starts(&doc, "5."), [(72.0, 700.0)]);
    assert_eq!(word_starts(&doc, "6."), [(72.0, 688.0)]);
}

/// A wide number of a Google Docs list: its text starts where that of a narrow number does, less
/// than a space after the number, so that no space may be read between them
/// ("14.\u{200B}Checking"). The text keeps its place when a letter is typed, and again when
/// one is typed into the row drawn anew.
#[test]
fn the_text_close_after_a_wide_google_docs_list_number_keeps_its_place() {
    let mut doc = google_docs_list_item("14.", 87.0, "Checking");
    assert_eq!(word_starts(&doc, "Checking"), [(90.0, 700.0)]);
    let typed = || text::BlockStyle { push_below: true, ids: true, paragraphs: true, list_item: true, ..Default::default() };
    for (from, to) in [("Checking", "Checkings"), ("Checkings", "Checkingsx")] {
        let block = text::text_blocks(&doc, 0).unwrap().remove(0);
        let draft = block.editor_text.replacen(from, to, 1);
        text::rewrite_block(&mut doc, 0, 0, Some(&draft), &typed()).unwrap();
        doc = reopen(&doc);
        assert_eq!(word_starts(&doc, to), [(90.0, 700.0)], "{from} to {to}");
        assert_eq!(word_starts(&doc, "14."), [(72.0, 700.0)]);
    }
}
