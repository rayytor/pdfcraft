//! Tests taken from PdfCraft (after v0.21.1, up to its nightly of 2026-12-31, commit 04ca55ba5)
//! together with the fixes they came with.

use super::*;

#[test]
fn moving_a_paragraph_moves_its_own_clip_too() {
    let field = "q 40 590 300 20 re W n BT /F1 12 Tf 0 0 0 rg 50 595 Td (Mobile: 12345) Tj ET Q";
    let content = format!("{field} BT /F1 12 Tf 50 700 Td (Heading) Tj ET");
    let mut doc = text_page(&content);
    let row = [40.0, 590.0, 340.0, 610.0];
    let below = [40.0, 440.0, 340.0, 460.0];
    assert!(ink_in(&doc, row) > 50);
    let index = editable_objects(&doc, 0).unwrap().iter().position(|o| o.text.as_deref() == Some("Mobile: 12345")).unwrap();
    move_objects(&mut doc, 0, &[ObjectTarget { kind: ObjectKind::Text, index }], [0.0, -150.0]).unwrap();
    let mut doc = reopen(&doc);
    assert!(ink_in(&doc, below) > 50, "the moved text shows below");
    assert_eq!(ink_in(&doc, row), 0, "and is gone from its row");
    assert!(close(first_rect_in_user_space(&doc), below), "its clip moved with it: {:?}", first_rect_in_user_space(&doc));
    assert!(ink_in(&doc, [40.0, 690.0, 340.0, 720.0]) > 50, "the text outside the clip stays");
    // Edited where it now is, it still shows (the editor's draft looked right; the page did not).
    let block = text::text_blocks(&doc, 0).unwrap().iter().position(|b| b.text == "Mobile: 12345").unwrap();
    text::replace_block(&mut doc, 0, block, "Mobile: 67890").unwrap();
    let mut doc = reopen(&doc);
    assert!(ink_in(&doc, below) > 50, "the edited text shows");
    // Moved again, sideways this time, the clip follows once more.
    let index = editable_objects(&doc, 0).unwrap().iter().position(|o| o.text.as_deref() == Some("Mobile: 67890")).unwrap();
    move_objects(&mut doc, 0, &[ObjectTarget { kind: ObjectKind::Text, index }], [200.0, 0.0]).unwrap();
    let doc = reopen(&doc);
    assert!(close(first_rect_in_user_space(&doc), [240.0, 440.0, 540.0, 460.0]), "{:?}", first_rect_in_user_space(&doc));
    assert!(ink_in(&doc, [240.0, 440.0, 540.0, 460.0]) > 50);

    // Under a scaled page transform the move is still in user space.
    let scaled = "q 0.5 0 0 0.5 0 0 cm q 80 1180 600 40 re W n BT /F1 24 Tf 100 1190 Td (Scaled) Tj ET Q Q";
    let mut doc = text_page(scaled);
    move_objects(&mut doc, 0, &[ObjectTarget { kind: ObjectKind::Text, index: 0 }], [0.0, -150.0]).unwrap();
    let doc = reopen(&doc);
    assert!(close(first_rect_in_user_space(&doc), below), "{:?}", first_rect_in_user_space(&doc));
    assert!(ink_in(&doc, below) > 50);

    // A clip that also holds a paragraph left behind stays where it is.
    let shared = "q 40 560 300 60 re W n BT /F1 12 Tf 50 595 Td (Moved) Tj ET BT /F1 12 Tf 50 565 Td (Stays) Tj ET Q";
    let mut doc = text_page(shared);
    let index = editable_objects(&doc, 0).unwrap().iter().position(|o| o.text.as_deref() == Some("Moved")).unwrap();
    move_objects(&mut doc, 0, &[ObjectTarget { kind: ObjectKind::Text, index }], [0.0, -150.0]).unwrap();
    let doc = reopen(&doc);
    assert!(close(first_rect_in_user_space(&doc), [40.0, 560.0, 340.0, 620.0]));
    assert!(ink_in(&doc, [40.0, 560.0, 340.0, 580.0]) > 30, "the text left behind still shows");

    // A field clip nested in a clip shared with other drawing still moves, within that clip,
    // which stays.
    let nested = "q 40 400 300 220 re W n 0 0 1 rg 300 600 10 10 re f q 40 590 200 20 re W n BT /F1 12 Tf 0 0 0 rg 50 595 Td (Nested) Tj ET Q Q";
    let mut doc = text_page(nested);
    let index = editable_objects(&doc, 0).unwrap().iter().position(|o| o.text.as_deref() == Some("Nested")).unwrap();
    move_objects(&mut doc, 0, &[ObjectTarget { kind: ObjectKind::Text, index }], [0.0, -150.0]).unwrap();
    let doc = reopen(&doc);
    assert!(ink_in(&doc, [40.0, 440.0, 240.0, 460.0]) > 30, "the moved text shows inside the shared clip");
    assert_eq!(ink_in(&doc, [40.0, 590.0, 240.0, 610.0]), 0, "and is gone from its row");
    assert!(close(first_rect_in_user_space(&doc), [40.0, 400.0, 340.0, 620.0]), "the shared clip stays");
}

fn ink_in(doc: &Document, r: [f64; 4]) -> usize {
    let bytes = write_incremental(doc, &SaveOptions::default()).unwrap();
    let mut renderer = pdfcraft_render::PageRenderer::new(Arc::new(bytes), pdfcraft_render::RenderConfig::default());
    let page =
        renderer.render(pdfcraft_render::RenderRequest { page: 0, kind: pdfcraft_render::RequestKind::Pixels, scale: 1.0, ..Default::default() });
    let mut dark = 0;
    for y in (800.0 - r[3]) as u32..(800.0 - r[1]) as u32 {
        for x in r[0] as u32..r[2] as u32 {
            let i = ((y * page.width + x) * 4) as usize;
            dark += usize::from(page.rgba.get(i..i + 4).is_some_and(|p| p[0] < 128 && p[3] > 0));
        }
    }
    dark
}

#[test]
fn wrapped_rows_of_slanted_text_keep_their_alignment() {
    let draft = "One two three four five six seven eight nine ten eleven twelve and a short end";
    for (cm, tm) in [
        ("1 0 0 1 0 0", "1 0 0 1"),
        ("1 0 0 1 0 0", "1 0 0.5 1"),
        ("1 0 0 1 0 0", "1 0 -0.5 1"),
        // The text axes now have different lengths and the shear comes entirely from cm.
        ("0 2 -1 0.5 600 0", "1 0 0 1"),
    ] {
        let page = text_page(&format!("q {cm} cm BT /F1 12 Tf {tm} 72 500 Tm (Original) Tj ET Q"));
        for align in [Align::Left, Align::Center, Align::Right, Align::Justify] {
            let mut doc = page.clone();
            let style = text::BlockStyle { align: Some(align), width: Some(105.0), ..Default::default() };
            text::rewrite_block(&mut doc, 0, 0, Some(draft), &style).unwrap();
            let rows = text::text_lines(&reopen(&doc), 0).unwrap();
            assert!(rows.len() >= 3, "expected several wraps: {rows:?}");
            let anchor = |line: &text::TextLine| {
                let [left, _, right, _] = line.frame_rect();
                match align {
                    Align::Left | Align::Justify => left,
                    Align::Center => (left + right) / 2.0,
                    Align::Right => right,
                }
            };
            for row in &rows[1..] {
                assert!((anchor(row) - anchor(&rows[0])).abs() < 0.1, "{cm} cm {tm} Tm {align:?}: {} vs {}", anchor(row), anchor(&rows[0]));
            }
        }
    }
}

#[test]
fn letters_a_subset_dropped_take_another_font_whatever_its_widths_say() {
    let doc = subset_with_full_widths_page();
    // Glyphs the subset has: the font stays.
    let mut kept = doc.clone();
    assert_eq!(text::replace_block(&mut kept, 0, 0, "2020").unwrap().substituted, None);
    assert_eq!(text::text_lines(&reopen(&kept), 0).unwrap().iter().find(|l| l.text == "2020").unwrap().font, "F3");
    // `w` and `e` have widths but no glyphs: written in the subset, they would draw as boxes.
    let mut grown = doc.clone();
    assert!(text::replace_block(&mut grown, 0, 0, "20wwewewe").unwrap().substituted.is_some(), "the new letters need another font");
    let lines = text::text_lines(&reopen(&grown), 0).unwrap();
    assert!(lines.iter().filter(|l| !l.text.trim().is_empty()).all(|l| l.font != "F3"), "{lines:?}");
}

fn subset_with_full_widths_page() -> Document {
    // Inter's glyph ids: w 984, e 614.
    subset_page_with_program(&inter_without(&[984, 614]))
}

fn inter_without(dropped: &[usize]) -> Vec<u8> {
    let mut bytes = include_bytes!("../../../assets/fonts/Inter-Regular.ttf").to_vec();
    let be16 = |b: &[u8], at: usize| usize::from(u16::from_be_bytes([b[at], b[at + 1]]));
    let be32 = |b: &[u8], at: usize| u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as usize;
    let table = |b: &[u8], tag: &[u8]| (0..be16(b, 4)).map(|i| 12 + i * 16).find(|at| &b[*at..*at + 4] == tag).map(|at| be32(b, at + 8)).unwrap();
    let (head, loca) = (table(&bytes, b"head"), table(&bytes, b"loca"));
    assert_eq!(be16(&bytes, head + 50), 1, "long loca offsets");
    for &gid in dropped {
        let next = loca + (gid + 1) * 4;
        let end: [u8; 4] = bytes[next..next + 4].try_into().unwrap();
        bytes[loca + gid * 4..loca + gid * 4 + 4].copy_from_slice(&end);
    }
    bytes
}

fn subset_page_with_program(program: &[u8]) -> Document {
    let mut doc = text_page("BT /F3 20 Tf 72 700 Td (20) Tj ET");
    let program = doc.add(Object::Stream(Stream::flate(Dict::new(), program)));
    let descriptor = Dict::from_iter([
        (b"Type".to_vec(), Object::name("FontDescriptor")),
        (b"FontName".to_vec(), Object::name("ABCDEF+SampleSans")),
        (b"Flags".to_vec(), Object::Int(32)),
        (b"FontFile2".to_vec(), Object::Ref(program)),
    ]);
    let font = Dict::from_iter([
        (b"Type".to_vec(), Object::name("Font")),
        (b"Subtype".to_vec(), Object::name("TrueType")),
        (b"BaseFont".to_vec(), Object::name("ABCDEF+SampleSans")),
        (b"FirstChar".to_vec(), Object::Int(32)),
        (b"LastChar".to_vec(), Object::Int(126)),
        (b"Widths".to_vec(), Object::Array(vec![Object::Int(600); 95])),
        (b"Encoding".to_vec(), Object::name("WinAnsiEncoding")),
        (b"FontDescriptor".to_vec(), Object::Dict(descriptor)),
    ]);
    let p = pdfcraft_model::pages(&doc)[0].obj;
    let fonts = Dict::from_iter([(b"F3".to_vec(), Object::Dict(font))]);
    doc.update_dict(p, |d| d.set(b"Resources".to_vec(), Object::Dict(Dict::from_iter([(b"Font".to_vec(), Object::Dict(fonts))])))).unwrap();
    doc
}

#[test]
fn editing_a_word_with_eacute_keeps_a_mac_roman_only_subset_font() {
    // Mac Roman 0x8E is é; WinAnsi 0xE9 is the PDF code for it.
    let entries = [(0x21, 0x391), (0x43, 0x1B), (0x61, 0xC6), (0x66, 0xFE), (0x8E, 0xEB)];
    let mut doc = mac_only_mono_page(&entries, "BT /F1 24 Tf 72 700 Td (Caf\\351) Tj ET");
    let edit = text::replace_line(&mut doc, 0, 0, "Café!").unwrap();
    assert_eq!(edit.substituted, None, "the source subset has the glyph for every edited character");
    let doc = reopen(&doc);
    let lines = text::text_lines(&doc, 0).unwrap();
    assert_eq!((lines[0].text.as_str(), lines[0].font.as_str()), ("Café!", "F1"));
    assert!(lines[0].base_font.contains("JetBrainsMono"), "{}", lines[0].base_font);
}

fn mac_only_mono_page(entries: &[(u8, u16)], content: &str) -> Document {
    mono_subset_page(mac_only_mono_program(entries), content)
}

fn mac_only_mono_program(entries: &[(u8, u16)]) -> Vec<u8> {
    let mut cmap: Vec<u8> = [0u16, 1, 1, 0].into_iter().flat_map(u16::to_be_bytes).collect();
    cmap.extend_from_slice(&12u32.to_be_bytes());
    cmap.extend(mac_format6(entries));
    mono_program(cmap)
}

fn mac_format6(entries: &[(u8, u16)]) -> Vec<u8> {
    let be16 = |out: &mut Vec<u8>, n: u16| out.extend_from_slice(&n.to_be_bytes());
    let mut ids = [0u16; 256];
    for &(code, gid) in entries {
        ids[usize::from(code)] = gid;
    }
    let mut sub = Vec::new();
    for n in [6u16, 10 + 2 * 256, 0, 0, 256] {
        be16(&mut sub, n);
    }
    for id in ids {
        be16(&mut sub, id);
    }
    sub
}

fn mono_program(cmap: Vec<u8>) -> Vec<u8> {
    let mut bytes = include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf").to_vec();
    let count = u16::from_be_bytes(bytes[4..6].try_into().unwrap()) as usize;
    let entry = (0..count).map(|i| 12 + i * 16).find(|i| &bytes[*i..*i + 4] == b"cmap").unwrap();
    let offset = bytes.len() as u32;
    bytes[entry + 8..entry + 12].copy_from_slice(&offset.to_be_bytes());
    bytes[entry + 12..entry + 16].copy_from_slice(&(cmap.len() as u32).to_be_bytes());
    bytes.extend(cmap);
    bytes
}

fn mono_subset_page(program: Vec<u8>, content: &str) -> Document {
    mono_subset_page_with_encoding(program, content, Object::name("WinAnsiEncoding"))
}

fn mono_subset_page_with_encoding(program: Vec<u8>, content: &str, encoding: Object) -> Document {
    let mut doc = text_page(content);
    let program = doc.add(Object::Stream(Stream::flate(Dict::new(), &program)));
    let descriptor = Dict::from_iter([
        (b"Type".to_vec(), Object::name("FontDescriptor")),
        (b"FontName".to_vec(), Object::name("ABCDEF+JetBrainsMono-Regular")),
        (b"Flags".to_vec(), Object::Int(32)),
        (b"FontFile2".to_vec(), Object::Ref(program)),
    ]);
    let font = Dict::from_iter([
        (b"Type".to_vec(), Object::name("Font")),
        (b"Subtype".to_vec(), Object::name("TrueType")),
        (b"BaseFont".to_vec(), Object::name("ABCDEF+JetBrainsMono-Regular")),
        (b"FirstChar".to_vec(), Object::Int(0)),
        (b"LastChar".to_vec(), Object::Int(255)),
        (b"Widths".to_vec(), Object::Array(vec![Object::Int(600); 256])),
        (b"Encoding".to_vec(), encoding),
        (b"FontDescriptor".to_vec(), Object::Dict(descriptor)),
    ]);
    let p = pdfcraft_model::pages(&doc)[0].obj;
    let fonts = Dict::from_iter([(b"F1".to_vec(), Object::Dict(font))]);
    doc.update_dict(p, |d| d.set(b"Resources".to_vec(), Object::Dict(Dict::from_iter([(b"Font".to_vec(), Object::Dict(fonts))])))).unwrap();
    doc
}

#[test]
fn editing_to_eacute_uses_the_fallback_when_only_mac_egrave_is_kept() {
    // Mac Roman 0xE9 is È; the WinAnsi code of È (0xC8) still draws it through the renderer's
    // glyph-name mapping, while WinAnsi é (0xE9) is not in the subset.
    let entries = [(0x21, 0x391), (0x43, 0x1B), (0x61, 0xC6), (0x66, 0xFE), (0xE9, 0x32)];
    let mut doc = mac_only_mono_page(&entries, "BT /F1 24 Tf 72 700 Td (Caf\\310) Tj ET");
    assert_eq!(text::text_lines(&doc, 0).unwrap()[0].text, "CafÈ");
    let edit = text::replace_line(&mut doc, 0, 0, "Café").unwrap();
    assert!(edit.substituted.is_some(), "WinAnsi é is absent and must use the fallback font: {edit:?}");
    let doc = reopen(&doc);
    let lines = text::text_lines(&doc, 0).unwrap();
    assert_eq!(lines[0].text, "Café");
    assert_ne!(lines[0].font, "F1", "the reopened page must use the substitute rather than the original font");
}

#[test]
fn a_one_row_paragraph_aligned_to_the_right_margin_keeps_its_right_edge() {
    // The page is 600 wide, so the right margin is at 564, and "15 October 2026" is 89.388 wide.
    let row = "BT /F1 12 Tf 474.612 740 Td (15 October 2026) Tj ET";
    let before = text::text_lines(&text_page(row), 0).unwrap()[0].rect;
    assert!((before[2] - 564.0).abs() < 0.01, "the row starts on the right margin: {before:?}");

    // Shorter text stays at the old right edge, and starts further right.
    let mut doc = text_page(row);
    assert_eq!(text::replace_block(&mut doc, 0, 0, "October").unwrap().substituted, None);
    let line = text::text_lines(&reopen(&doc), 0).unwrap().swap_remove(0);
    assert_eq!(line.text, "October");
    assert!((line.rect[2] - before[2]).abs() < 0.5, "right edge {} → {}", before[2], line.rect[2]);
    assert!(line.rect[0] > before[0] + 1.0, "shorter text starts further right: {:?} vs {before:?}", line.rect);

    // Longer text grows to the left; once it no longer fits, every row ends at the same edge and
    // none of them starts left of the left margin.
    let mut doc = text_page(row);
    text::replace_block(
        &mut doc,
        0,
        0,
        "15 October 2026 with many more words added so that this single row has to become much much longer than the page is wide",
    )
    .unwrap();
    let lines = text::text_lines(&reopen(&doc), 0).unwrap();
    assert!(lines.len() > 1, "it has to wrap: {lines:?}");
    for line in &lines {
        assert!((line.rect[2] - before[2]).abs() < 0.5, "row right edge {} → {}", before[2], line.rect[2]);
        assert!(line.rect[0] >= 36.0 - 0.5, "row runs off the left margin: {:?}", line.rect);
    }
}

#[test]
fn a_full_width_one_row_paragraph_stays_left_aligned_when_shortened() {
    let text = "Dear reader, this row is written long enough to fill the measure of the page";
    let probe = text::text_lines(&text_page(&format!("BT /F1 12 Tf 0 700 Td ({text}) Tj ET")), 0).unwrap()[0].rect;
    let width = probe[2] - probe[0];
    // Horizontal scaling makes the row exactly the 528 pt measure, so its left edge is the
    // left margin too: the full-width case the bug is about.
    let tz = 528.0 / width * 100.0;
    // A body row on the left margin: without a neighbour, `is_centred` reads a lone full-width
    // row as centred and `right_anchored_row` is never reached.
    let page = format!("BT /F1 12 Tf {tz} Tz 36 700 Td ({text}) Tj ET BT /F1 12 Tf 36 600 Td (Body text) Tj ET");
    let edited = |lines: Vec<_>| lines.into_iter().find(|l: &text::TextLine| l.rect[1] > 650.0).expect("the edited row");
    let before = edited(text::text_lines(&text_page(&page), 0).unwrap()).rect;
    assert!((before[2] - 564.0).abs() < 0.5, "the row ends on the right margin: {before:?}");
    assert!((before[0] - 36.0).abs() < 0.5, "and starts on the left margin: {before:?}");

    let mut doc = text_page(&page);
    text::replace_block(&mut doc, 0, 0, "Short").unwrap();
    let line = edited(text::text_lines(&reopen(&doc), 0).unwrap());
    assert_eq!(line.text, "Short", "the full-width row is the one edited");
    assert!((line.rect[0] - before[0]).abs() < 0.5, "left edge {} → {}", before[0], line.rect[0]);
}

#[test]
fn text_in_different_clips_is_not_one_block() {
    let cells = "q 50 700 m 110 700 l 110 740 l 50 740 l h W* n BT /F1 12 Tf 0 0 1 rg 1 0 0 1 70 712 Tm (Note1) Tj ET Q\n\
                 q 115 700 m 540 700 l 540 740 l 115 740 l h W* n BT /F1 22 Tf 0 g 1 0 0 1 120 712 Tm (Heading FAQ) Tj ET Q";
    let texts = |doc: &Document| text::text_blocks(doc, 0).unwrap().into_iter().map(|b| b.text).collect::<Vec<_>>();
    let mut doc = text_page(cells);
    assert_eq!(texts(&doc), ["Note1", "Heading FAQ"]);
    // Editing the heading rewrites it in its own cell, where its clip still shows it.
    text::replace_block(&mut doc, 0, 1, "Changed FAQ").unwrap();
    let doc = reopen(&doc);
    assert_eq!(texts(&doc), ["Note1", "Changed FAQ"]);
    let heading = text::text_blocks(&doc, 0).unwrap()[1].rect;
    assert!(heading[0] > 115.0 && heading[2] < 540.0, "{heading:?}");
    // The same two runs under one clip still read as one paragraph.
    let one = "q 50 700 490 40 re W n BT /F1 12 Tf 1 0 0 1 70 712 Tm (Note1) Tj ET BT /F1 12 Tf 1 0 0 1 110 712 Tm (Heading FAQ) Tj ET Q";
    assert_eq!(texts(&text_page(one)), ["Note1 Heading FAQ"]);
}

#[test]
fn clips_with_equal_bounds_but_different_shapes_are_not_one_block() {
    let halves = "q 50 700 60 40 re 80 700 30 40 re W* n BT /F1 12 Tf 1 0 0 1 52 712 Tm (Left) Tj ET Q\n\
                  q 50 700 60 40 re 50 700 30 40 re W* n BT /F1 12 Tf 1 0 0 1 82 712 Tm (Right) Tj ET Q";
    let texts = text::text_blocks(&text_page(halves), 0).unwrap().into_iter().map(|b| b.text).collect::<Vec<_>>();
    assert_eq!(texts, ["Left", "Right"]);
}

#[test]
fn editing_glyphless_ocr_text_substitutes_a_visible_font() {
    let mut one_glyph_ttf = include_bytes!("../../../assets/fonts/Inter-Regular.ttf").to_vec();
    let count = u16::from_be_bytes(one_glyph_ttf[4..6].try_into().unwrap()) as usize;
    let loca_rec = (0..count).map(|i| 12 + i * 16).find(|i| &one_glyph_ttf[*i..*i + 4] == b"loca").unwrap();
    let loca_off = u32::from_be_bytes(one_glyph_ttf[loca_rec + 8..loca_rec + 12].try_into().unwrap()) as usize;
    let loca_len = u32::from_be_bytes(one_glyph_ttf[loca_rec + 12..loca_rec + 16].try_into().unwrap()) as usize;
    one_glyph_ttf[loca_off..loca_off + 8].fill(0);
    for chunk in one_glyph_ttf[loca_off + 8..loca_off + loca_len].as_chunks_mut::<4>().0 {
        *chunk = 4u32.to_be_bytes();
    }

    let make_page = |content: &str, base: &str| {
        let mut doc = text_page(content);
        let program = doc.add(Object::Stream(Stream::flate(Dict::new(), &one_glyph_ttf)));
        let cid_to_gid = doc.add(Object::Stream(Stream::flate(Dict::new(), &[0, 1].repeat(256))));
        let cmap = b"1 begincodespacerange <0000> <FFFF> endcodespacerange 1 beginbfrange <0000> <00FF> <0000> endbfrange";
        let unicode = doc.add(Object::Stream(Stream::flate(Dict::new(), cmap)));
        let descriptor = Dict::from_iter([
            (b"Type".to_vec(), Object::name("FontDescriptor")),
            (b"FontName".to_vec(), Object::name(base)),
            (b"Flags".to_vec(), Object::Int(5)),
            (b"FontBBox".to_vec(), Object::Array([0, -207, 500, 718].map(Object::Int).to_vec())),
            (b"Ascent".to_vec(), Object::Int(718)),
            (b"Descent".to_vec(), Object::Int(-207)),
            (b"FontFile2".to_vec(), Object::Ref(program)),
        ]);
        let cid_font = Dict::from_iter([
            (b"Type".to_vec(), Object::name("Font")),
            (b"Subtype".to_vec(), Object::name("CIDFontType2")),
            (b"BaseFont".to_vec(), Object::name(base)),
            (b"CIDToGIDMap".to_vec(), Object::Ref(cid_to_gid)),
            (b"DW".to_vec(), Object::Int(500)),
            (b"W".to_vec(), Object::Array(vec![Object::Int(32), Object::Array(vec![Object::Int(285)])])),
            (b"FontDescriptor".to_vec(), Object::Dict(descriptor)),
        ]);
        let font = Dict::from_iter([
            (b"Type".to_vec(), Object::name("Font")),
            (b"Subtype".to_vec(), Object::name("Type0")),
            (b"BaseFont".to_vec(), Object::name(base)),
            (b"Encoding".to_vec(), Object::name("Identity-H")),
            (b"DescendantFonts".to_vec(), Object::Array(vec![Object::Dict(cid_font)])),
            (b"ToUnicode".to_vec(), Object::Ref(unicode)),
        ]);
        let p = pdfcraft_model::pages(&doc)[0].obj;
        let fonts = Dict::from_iter([(b"F0".to_vec(), Object::Dict(font))]);
        doc.update_dict(p, |d| d.set(b"Resources".to_vec(), Object::Dict(Dict::from_iter([(b"Font".to_vec(), Object::Dict(fonts))])))).unwrap();
        doc
    };

    // Single-line OCR paragraph (rewrite_block_from path) and replace_line path.
    let single = "BT 3 Tr 0.055 Tw -0.581 Tc 100 Tz /F0 15.75 Tf 1 0 0 1 114.75 568.8 Tm \
                  [<0044> -27 <0065> -23 <0020> -22 <006B> -29 <0069> -28 <006E> -27 <0064> -29 <0065> -23 <0072> -28 <0065> -23 <006E>] TJ ET";
    for base in ["Glyphless", "CustomOCR"] {
        let mut doc = make_page(single, base);
        assert!(text::text_editor_fonts(&doc, 0).unwrap().iter().all(|f| f.choice_only), "{base} must not be loaded into the inline editor");
        let before = text::text_blocks(&doc, 0).unwrap();
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].text, "De kinderen");
        assert!(before[0].invisible);

        let edit = text::replace_block(&mut doc, 0, 0, "De Kinderen").unwrap();
        assert_eq!(edit.substituted.as_deref(), Some("Helvetica"), "{base} must substitute Helvetica instead of drawing in /F0");
        let after = text::text_blocks(&reopen(&doc), 0).unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].text, "De Kinderen");
        assert!(!after[0].invisible, "the edited OCR paragraph is now visible");
        assert_eq!(after[0].base_font, "Helvetica");

        let mut line_doc = make_page(single, base);
        let line_edit = text::replace_line(&mut line_doc, 0, 0, "De Kinderen").unwrap();
        assert_eq!(line_edit.substituted.as_deref(), Some("Helvetica"), "{base} replace_line must also substitute");
        assert_eq!(text::text_lines(&reopen(&line_doc), 0).unwrap()[0].base_font, "Helvetica");
    }

    // Multi-run OCR phrase on one row with slightly different OCR font sizes (rewrite_styled_block
    // path): both runs switch to the visible substitute font and keep calibrated widths without
    // stretching spaces to 200%.
    let multi_run = "BT 3 Tr /F0 15.75 Tf 1 0 0 1 114.75 568.8 Tm <004400650020006B0069006E0064006500720065006E> Tj ET \
                     BT 3 Tr /F0 15.5 Tf 1 0 0 1 205.0 568.8 Tm <006B0075006E006E0065006E> Tj ET";
    let mut doc = make_page(multi_run, "Glyphless");
    let before_lines = text::text_lines(&doc, 0).unwrap();
    let before = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].lines.len(), 2, "two runs on one OCR row");
    let edit = text::replace_block(&mut doc, 0, 0, "De kinderen Kunnen").unwrap();
    assert_eq!(edit.substituted.as_deref(), Some("Helvetica"));
    let lines = text::text_lines(&reopen(&doc), 0).unwrap();
    assert_eq!(lines.iter().map(|l| l.text.trim()).collect::<Vec<_>>(), ["De kinderen", "Kunnen"]);
    for line in &lines {
        assert_eq!(line.base_font, "Helvetica", "every run must use the visible substitute font: {line:?}");
    }
    let old_w = before_lines[0].rect[2] - before_lines[0].rect[0];
    let new_w = lines[0].rect[2] - lines[0].rect[0];
    assert!((new_w - old_w).abs() < 5.0, "calibrated first run keeps its width ({old_w} -> {new_w}): {lines:?}");
    assert!(lines[1].rect[0] >= lines[0].rect[2] - 1.0, "calibrated first run does not stretch into the second: {lines:?}");
    let blocks = text::text_blocks(&reopen(&doc), 0).unwrap();
    assert!(!blocks[0].invisible, "the whole rewritten paragraph is visible");

    // High WinAnsi characters on a glyphless OCR line also use the Helvetica substitute rather
    // than /F0, and explicitly selecting the glyphless resource is refused.
    let mut win_ansi_doc = make_page(single, "Glyphless");
    let win_edit = text::replace_block(&mut win_ansi_doc, 0, 0, "De kinderen € — café").unwrap();
    assert_eq!(win_edit.substituted.as_deref(), Some("Helvetica"));
    assert_eq!(text::text_blocks(&reopen(&win_ansi_doc), 0).unwrap()[0].text, "De kinderen € — café");

    let mut explicit = make_page(single, "Glyphless");
    let explicit_err =
        text::rewrite_block(&mut explicit, 0, 0, Some("De Kinderen"), &BlockStyle { resource: Some("F0".into()), ..Default::default() });
    assert!(explicit_err.is_err(), "explicitly selecting a glyphless font resource must be refused");

    // Legitimate whitespace-only subsets and 1-glyph subsets with intentional CID aliases remain
    // exposed to the inline editor and accepted when explicitly selected as a resource.
    let mut zero_glyph_ttf = one_glyph_ttf.clone();
    zero_glyph_ttf[loca_off..loca_off + loca_len].fill(0);
    let mut ws_doc = text_page("BT /F0 12 Tf 1 0 0 1 72 700 Tm <0001> Tj /WS 12 Tf ( ) Tj ET");
    let ws_prog = ws_doc.add(Object::Stream(Stream::flate(Dict::new(), &zero_glyph_ttf)));
    let ws_desc = Dict::from_iter([(b"FontName".to_vec(), Object::name("ABCDEF+SpaceOnly")), (b"FontFile2".to_vec(), Object::Ref(ws_prog))]);
    let ws_font = Dict::from_iter([
        (b"Type".to_vec(), Object::name("Font")),
        (b"Subtype".to_vec(), Object::name("TrueType")),
        (b"BaseFont".to_vec(), Object::name("ABCDEF+SpaceOnly")),
        (b"Encoding".to_vec(), Object::name("WinAnsiEncoding")),
        (b"FirstChar".to_vec(), Object::Int(32)),
        (b"LastChar".to_vec(), Object::Int(32)),
        (b"Widths".to_vec(), Object::Array(vec![Object::Int(250)])),
        (b"FontDescriptor".to_vec(), Object::Dict(ws_desc)),
    ]);
    let alias_prog = ws_doc.add(Object::Stream(Stream::flate(Dict::new(), &one_glyph_ttf)));
    let alias_map = ws_doc.add(Object::Stream(Stream::flate(Dict::new(), &[0, 0, 0, 1, 0, 1, 0, 1])));
    let alias_tu = ws_doc.add(Object::Stream(Stream::flate(Dict::new(), b"2 beginbfchar <0001> <0041> <0002> <0061> endbfchar")));
    let alias_desc = Dict::from_iter([(b"FontName".to_vec(), Object::name("ABCDEF+AliasOne")), (b"FontFile2".to_vec(), Object::Ref(alias_prog))]);
    let alias_cid = Dict::from_iter([
        (b"Type".to_vec(), Object::name("Font")),
        (b"Subtype".to_vec(), Object::name("CIDFontType2")),
        (b"BaseFont".to_vec(), Object::name("ABCDEF+AliasOne")),
        (b"CIDToGIDMap".to_vec(), Object::Ref(alias_map)),
        (b"W".to_vec(), Object::Array(vec![Object::Int(1), Object::Array(vec![Object::Int(600), Object::Int(600)])])),
        (b"FontDescriptor".to_vec(), Object::Dict(alias_desc)),
    ]);
    let alias_font = Dict::from_iter([
        (b"Type".to_vec(), Object::name("Font")),
        (b"Subtype".to_vec(), Object::name("Type0")),
        (b"BaseFont".to_vec(), Object::name("ABCDEF+AliasOne")),
        (b"Encoding".to_vec(), Object::name("Identity-H")),
        (b"DescendantFonts".to_vec(), Object::Array(vec![Object::Dict(alias_cid)])),
        (b"ToUnicode".to_vec(), Object::Ref(alias_tu)),
    ]);
    let p = pdfcraft_model::pages(&ws_doc)[0].obj;
    let fonts = Dict::from_iter([(b"F0".to_vec(), Object::Dict(alias_font)), (b"WS".to_vec(), Object::Dict(ws_font))]);
    ws_doc.update_dict(p, |d| d.set(b"Resources".to_vec(), Object::Dict(Dict::from_iter([(b"Font".to_vec(), Object::Dict(fonts))])))).unwrap();
    let editor_resources: Vec<_> = text::text_editor_fonts(&ws_doc, 0).unwrap().into_iter().map(|f| f.resource).collect();
    assert!(editor_resources.contains(&"F0".to_string()) && editor_resources.contains(&"WS".to_string()), "{editor_resources:?}");
    let mut ws_only = ws_doc.clone();
    text::rewrite_block(&mut ws_only, 0, 0, Some(" "), &BlockStyle { resource: Some("WS".into()), ..Default::default() }).unwrap();
    text::rewrite_block(&mut ws_doc, 0, 0, Some("Aa"), &BlockStyle { resource: Some("F0".into()), ..Default::default() }).unwrap();
    assert_eq!(text::text_blocks(&reopen(&ws_doc), 0).unwrap()[0].text, "Aa");
}

#[test]
fn a_paragraph_across_two_subsets_of_one_font_keeps_its_scale() {
    let doc = two_type3_subsets("BT /F1 20 Tf 72 700 Td (ab ) Tj /F2 20 Tf (cd) Tj /F1 20 Tf 0 -24 Td (ba ) Tj /F2 20 Tf (dc) Tj ET", 0);
    let (scales, content) = rewritten_scales(doc);
    assert_eq!(scales, ["100 Tz"; 3], "{content}");
    assert!(content.contains("(ba ) Tj") && content.contains("(cd) Tj"), "{content}");
}

fn rewritten_scales(mut doc: Document) -> (Vec<String>, String) {
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    let draft = blocks[0].editor_text.replacen("ab", "ba", 1);
    assert!(draft.contains('\n'), "{draft:?}");
    text::replace_block(&mut doc, 0, 0, &draft).unwrap();
    let content = String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned();
    (content.lines().filter(|l| l.ends_with(" Tz")).map(str::to_owned).collect(), content)
}

fn two_type3_subsets(content: &str, fillers: usize) -> Document {
    type3_subsets(content, fillers, &[&[(32, "space", 250), (97, "a", 500), (98, "b", 500)], &[(99, "c", 500), (100, "d", 500)]])
}

fn type3_subsets(content: &str, fillers: usize, subsets: &[&[(u32, &str, u32)]]) -> Document {
    let (descriptor, proc) = (5 + subsets.len(), 6 + subsets.len());
    let type3 = |glyphs: &[(u32, &str, u32)]| {
        let (first, last) = (glyphs[0].0, glyphs[glyphs.len() - 1].0);
        let widths: Vec<String> = (first..=last).map(|code| glyphs.iter().find(|g| g.0 == code).map_or(0, |g| g.2).to_string()).collect();
        let names: Vec<String> = glyphs.iter().map(|(code, name, _)| format!("{code} /{name}")).collect();
        let procs: Vec<String> = glyphs.iter().map(|(_, name, _)| format!("/{name} {proc} 0 R")).collect();
        format!(
            "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar {first} /LastChar {last}              /Widths [{}] /Encoding << /Type /Encoding /Differences [{}] >> /CharProcs << {} >> /Resources << >> /FontDescriptor {descriptor} 0 R >>",
            widths.join(" "),
            names.join(" "),
            procs.join(" "),
        )
    };
    let fillers: String = (0..fillers).map(|i| format!("/A{i:04} 5 0 R ")).collect();
    let names: String = (0..subsets.len()).map(|i| format!("/F{} {} 0 R ", i + 1, i + 5)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << {fillers}{names}>> >> >>"),
        stream("", content),
    ];
    objects.extend(subsets.iter().map(|glyphs| type3(glyphs)));
    objects.push("<< /Type /FontDescriptor /FontName /AAAAAA+Inter /Flags 32 /FontBBox [0 0 1000 1000] /ItalicAngle 0 /Ascent 1000 /Descent 0 /CapHeight 700 /StemV 80 >>".to_owned());
    objects.push(stream("", "500 0 d0"));
    build(&objects.iter().map(String::as_str).collect::<Vec<_>>())
}

#[test]
fn a_paragraph_with_a_tab_edits_when_rewritten_run_by_run() {
    // A subset with glyphs for a and b only (F2), as the reporter's file has a subset of Arial.
    let content = "BT /F2 11 Tf 60 500 Td (ab) Tj /Span << /ActualText <feff0009> >> BDC (a) Tj EMC 14 0 Td (ba) Tj ET";
    // Only the tab: U+000B and U+000C are row breaks, so they split the paragraph instead.
    let control = '\t';
    let mut doc = text_page(content);
    let before = text::text_blocks(&doc, 0).unwrap();
    assert!(before[0].text.contains('\t'), "the tab reads back: {:?}", before[0].text);
    // A line break is rewritten run by run.
    let replacement = format!("{}\nab{control}ba", before[0].text);
    text::replace_block(&mut doc, 0, 0, &replacement).unwrap_or_else(|e| panic!("{control:?}: {e}"));
    let doc = reopen(&doc);
    let after: Vec<String> = text::text_lines(&doc, 0).unwrap().into_iter().map(|l| l.text).collect();
    assert_eq!(after.len(), 2, "{control:?}: {after:?}");
    assert!(after.iter().all(|l| l.starts_with("ab") && l.ends_with("ba") && !l.contains(control)), "{control:?}: {after:?}");
    // Written as a space, not dropped.
    assert_eq!(after[1], "ab ba", "{control:?}: {after:?}");
}

#[test]
fn form_artwork_with_its_bbox_corners_in_another_order_is_listed() {
    for bbox in [[10, 70, 110, 20], [110, 20, 10, 70], [110, 70, 10, 20], [10, 20, 110, 70]] {
        let mut doc = fixture();
        let mut form = Dict::new();
        form.set(b"Subtype".to_vec(), Object::name("Form"));
        form.set(b"BBox".to_vec(), Object::Array(bbox.map(Object::Int).to_vec()));
        let artwork = doc.add(Object::Stream(Stream::flate(form, b"1 0 0 rg 10 20 100 50 re f")));
        doc.update_dict(pdfcraft_cos::ObjRef::new(6, 0), |d| {
            let mut xo = Dict::new();
            xo.set(b"Figure".to_vec(), Object::Ref(artwork));
            d.set(b"XObject".to_vec(), Object::Dict(xo));
        })
        .unwrap();
        doc.set(pdfcraft_cos::ObjRef::new(7, 0), Object::Stream(Stream::flate(Dict::new(), b"q 1 0 0 1 40 80 cm /Figure Do Q")));
        let mut doc = reopen(&doc);
        let imgs = images::page_images(&doc, 0).unwrap();
        assert_eq!(imgs.len(), 1, "BBox {bbox:?}");
        assert!(imgs[0].is_form && close(imgs[0].rect, [50.0, 100.0, 150.0, 150.0]), "BBox {bbox:?}: {:?}", imgs[0].rect);
        let target = [60.0, 110.0, 160.0, 160.0];
        images::change_image(&mut doc, 0, 0, &images::ImageChange::Transform(images::rect_to_rect(imgs[0].rect, target))).unwrap();
        let doc = reopen(&doc);
        assert!(close(images::page_images(&doc, 0).unwrap()[0].rect, target), "BBox {bbox:?}: moved");
    }
    // No area, in either order: still skipped.
    for bbox in [[10, 20, 10, 70], [10, 70, 110, 70]] {
        let mut doc = fixture();
        let mut form = Dict::new();
        form.set(b"Subtype".to_vec(), Object::name("Form"));
        form.set(b"BBox".to_vec(), Object::Array(bbox.map(Object::Int).to_vec()));
        let artwork = doc.add(Object::Stream(Stream::flate(form, b"0 g 10 20 100 50 re f")));
        doc.update_dict(pdfcraft_cos::ObjRef::new(6, 0), |d| {
            let mut xo = Dict::new();
            xo.set(b"Figure".to_vec(), Object::Ref(artwork));
            d.set(b"XObject".to_vec(), Object::Dict(xo));
        })
        .unwrap();
        doc.set(pdfcraft_cos::ObjRef::new(7, 0), Object::Stream(Stream::flate(Dict::new(), b"/Figure Do")));
        assert!(images::page_images(&reopen(&doc), 0).unwrap().is_empty(), "BBox {bbox:?}");
    }
}

fn spaced_page(content: &str) -> Document {
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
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

/// A word processor can put each body paragraph in a text object, using extra space
/// between objects or just the short final line of justified text to mark the break.
#[test]
fn separate_body_paragraphs_keep_their_neighbour_when_edited() {
    for (extra, word_spacing) in [(0.0, 0.0), (0.0, 0.6), (3.0, 0.0), (6.0, 0.0)] {
        let lower = 700.0 - 27.0 - extra;
        let mut doc = spaced_page(&format!(
            "BT /F1 10 Tf 13.5 TL 72 700 Td {word_spacing} Tw (First body row spans the column.) Tj T* 0 Tw (Short end.) Tj ET \
             BT /F1 10 Tf 13.5 TL 72 {lower} Td {word_spacing} Tw (Other body row spans the column.) Tj T* 0 Tw (Other end.) Tj ET"
        ));
        let blocks = text::text_blocks(&doc, 0).unwrap();
        if extra == 0.0 && word_spacing == 0.0 {
            // A short row without other evidence is common in left-aligned text.
            assert_eq!(blocks.len(), 1);
            continue;
        }
        assert_eq!(blocks.len(), 2, "extra spacing {extra}");
        let neighbour = &blocks[1];
        text::replace_block(&mut doc, 0, 0, "One row\nTwo rows\nThree rows").unwrap();
        let saved = text::text_blocks(&reopen(&doc), 0).unwrap();
        assert_eq!(saved.len(), 2);
        assert_eq!(saved[1].text, neighbour.text);
        assert_eq!(saved[1].rect, neighbour.rect);
    }
}

/// The cover of the Federal Reserve's July 2024 report draws one title in pieces of two sizes, each in
/// a clip of its own that leaves room for all of them: it is one title, not four.
#[test]
fn pieces_of_a_title_whose_clips_show_all_of_it_are_one_block() {
    let title = "q 40 680 500 60 re W n BT /F1 24 Tf 1 0 0 1 50 700 Tm (M) Tj ET Q \
                 q 41 681 498 58 re W n BT /F1 22 Tf 1 0 0 1 70 700 Tm (onetary ) Tj ET Q \
                 q 40 680 499 60 re W n BT /F1 24 Tf 1 0 0 1 148 700 Tm (P) Tj ET Q \
                 q 42 680 498 60 re W n BT /F1 22 Tf 1 0 0 1 164 700 Tm (olicy) Tj ET Q";
    let blocks = text::text_blocks(&text_page(title), 0).unwrap();
    assert_eq!(blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["Monetary Policy"]);
}

/// Text pushed down by a paragraph that grew above it goes with its own clip too, as when it is
/// moved by hand.
#[test]
fn text_pushed_down_moves_its_own_clip_too() {
    let content = "BT /F1 12 Tf 50 700 Td (A row that is typed in) Tj ET \
                   q 40 675 300 20 re W n BT /F1 12 Tf 50 680 Td (Mobile: 12345) Tj ET Q";
    let mut doc = text_page(content);
    let style = BlockStyle { push_below: true, ..Default::default() };
    text::rewrite_block(&mut doc, 0, 0, Some("A row that is typed in\nand a second one\nand a third one"), &style).unwrap();
    let doc = reopen(&doc);
    let field = text::text_blocks(&doc, 0).unwrap().into_iter().find(|b| b.text.contains("Mobile")).expect("the field is still read").rect;
    assert!(field[3] < 675.0, "pushed below its old place: {field:?}");
    assert!(ink_in(&doc, field) > 0, "and drawn there");
}

/// Typed on key by key, as Dokuman does, a right-aligned row (in one style or two) keeps its right
/// edge: before and after it wraps, and when the text is taken away again. PdfCraft's fix holds
/// for a row whose text is replaced, not for one that is added to.
#[test]
fn a_right_aligned_row_keeps_its_right_edge_under_typing() {
    let style = text::BlockStyle { paragraphs: true, push_below: true, list_item: true, ..Default::default() };
    let long = " and more words of a long text, on and on until it is far too long for one row of the page, wraps";
    for row in ["474.612 740 Td (15 October 2026) Tj", "460.9 740 Td (15 ) Tj /F6 12 Tf (October 2026) Tj"] {
        let mut doc = text_page(&format!("BT /F1 12 Tf {row} ET BT /F1 12 Tf 60 600 Td (Other text of the page) Tj ET"));
        let mut rows = 1;
        for end in (1..=long.len()).chain((0..long.len()).rev()) {
            let draft = format!("15 October 2026{}", &long[..end]);
            text::rewrite_block(&mut doc, 0, 0, Some(&draft), &style).unwrap();
            let block = text::text_blocks(&doc, 0).unwrap().swap_remove(0);
            let lines = text::text_lines(&doc, 0).unwrap();
            for row in &block.rows {
                let words: Vec<_> = row.iter().flat_map(|i| &lines[*i].ink).collect();
                let (left, right) = (words.iter().map(|r| r[0]).fold(f64::MAX, f64::min), words.iter().map(|r| r[2]).fold(0.0, f64::max));
                assert!((right - 564.0).abs() < 0.5 && left > 35.5, "{draft:?}: {left} to {right}");
            }
            rows = rows.max(block.rows.len());
        }
        assert_eq!(rows, 2, "it wrapped on the way");
        let line = text::text_lines(&reopen(&doc), 0).unwrap().into_iter().filter(|l| l.baseline()[1] > 700.0).map(|l| l.rect[2]).fold(0.0, f64::max);
        assert!((line - 564.0).abs() < 0.5, "back where it was: {line}");
    }
}

/// An indented line that happens to end about where another line of a ragged page ends is not
/// right-aligned: it stays where it starts as it is typed on.
#[test]
fn an_indented_line_ending_near_another_stays_where_it_starts() {
    let mut doc =
        text_page("BT /F1 12 Tf 90 740 Td (An indented line of its own) Tj ET BT /F1 12 Tf 60 600 Td (Other text of this page, longer it) Tj ET");
    let before = text::text_lines(&doc, 0).unwrap();
    assert!((before[0].rect[2] - before[1].rect[2]).abs() < 4.0, "they end close to each other: {before:?}");
    text::rewrite_block(&mut doc, 0, 0, Some("An indented line of its own, longer"), &text::BlockStyle::default()).unwrap();
    assert!((text::text_lines(&doc, 0).unwrap()[0].rect[0] - before[0].rect[0]).abs() < 0.01);
}
/// Typing a heading longer moves the coloured panel under it before the texts in and below the
/// panel; those are still the texts to move once the panel no longer lies behind them. Every
/// letter goes in, and the panel keeps its texts.
#[test]
fn a_heading_typed_longer_moves_a_panel_with_its_texts() {
    let style = text::BlockStyle { push_below: true, list_item: true, paragraphs: true, ..Default::default() };
    let mut doc = text_page(
        "0.85 0.92 1 rg 60 610 300 60 re f 0 g BT /F1 18 Tf 72 700 Td (Yearly report) Tj /F6 11 Tf 0 -20 Td (Prepared for the board) Tj ET \
         BT /F1 12 Tf 72 640 Td (Text in the panel) Tj ET BT /F1 12 Tf 72 620 Td (Second row in it) Tj 0 -18 Td (Outside, under the panel) Tj ET",
    );
    let texts = |doc: &Document| text::text_blocks(doc, 0).unwrap().into_iter().map(|b| b.reflow_text).collect::<Vec<_>>();
    let below = ["Prepared for the board", "Text in the panel\nSecond row in it", "Outside, under the panel"];
    let mut draft = "Yearly report".to_owned();
    assert_eq!(texts(&doc)[1..], below);
    let gap = |doc: &Document| text::text_blocks(doc, 0).unwrap()[2].rect[1] - text::painted_paths(doc, 0)[0][1];
    let before = gap(&doc);
    for c in " of the whole school for all of its many classes and for everyone who teaches in them".chars() {
        draft.push(c);
        text::rewrite_block(&mut doc, 0, 0, Some(&draft), &style).unwrap();
        let now = texts(&doc);
        assert_eq!(now[0], draft);
        assert_eq!(now[1..], below, "{draft:?}");
        assert!((gap(&doc) - before).abs() < 0.01, "{draft:?}: the panel goes as far as its texts");
    }
    assert!(text::text_blocks(&doc, 0).unwrap()[2].rect[3] < 640.0, "what is below did move");
}
