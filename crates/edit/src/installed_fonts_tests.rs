//! Letters a paragraph's font lacks come from the same font installed on the computer, else
//! from the closest installed font of the same kind, embedded either way, and the edit says
//! which font stood in. The "installed" fonts here are the repository's own (`assets/fonts`:
//! Inter, JetBrains Mono), so the tests don't depend on this computer's fonts.

use super::*;
use crate::text::{FontSubstitute, SubstituteKind, TEST_INSTALLED_FONTS};
use pdfcraft_fonts::installed::InstalledFonts;

/// A page with one paragraph, "Hello world here", in `/F1`: a WinAnsi TrueType font named
/// `base_font`, not embedded, every glyph half an em wide.
fn page_in(base_font: &str) -> Document {
    let widths = vec!["500"; 224].join(" ");
    let content = "BT /F1 12 Tf 1 0 0 1 72 700 Tm (Hello world here) Tj ET";
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!(
            "<< /Type /Font /Subtype /TrueType /BaseFont /{base_font} /FirstChar 32 /LastChar 255 /Widths [{widths}] /Encoding /WinAnsiEncoding >>"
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

/// A page showing `content` with `/F1` and `/F2`, two font objects of one font (`ABCDEF+Times`):
/// `/F1` a WinAnsi TrueType font, `/F2` a two-byte (Type 0) one whose code 1 is `ğ`, as a lesson
/// book keeps its Turkish letters.
fn two_subsets_page(content: &str) -> Document {
    let widths = vec!["500"; 224].join(" ");
    let font = format!(
        "<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+Times /FirstChar 32 /LastChar 255 /Widths [{widths}] /Encoding /WinAnsiEncoding >>"
    );
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R /F2 6 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        font,
        "<< /Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Times /Encoding /Identity-H /DescendantFonts [7 0 R] /ToUnicode 8 0 R >>".into(),
        "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /ABCDEF+Times /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /W [1 [500]] /DW 500 >>".into(),
        format!("<< /Length {} >>\nstream\n{TO_UNICODE}\nendstream", TO_UNICODE.len()),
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

const TO_UNICODE: &str = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /T def 1 begincodespacerange <0000> <FFFF> endcodespacerange 1 beginbfchar <0001> <011F> endbfchar endcmap CMapName currentdict /CMap defineresource pop end end";

/// Runs `f` with the repository's fonts as this thread's installed fonts (or none).
fn with_installed<T>(repository_fonts: bool, f: impl FnOnce() -> T) -> T {
    let fonts = if repository_fonts {
        InstalledFonts::scan(&[std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts")])
    } else {
        InstalledFonts::default()
    };
    TEST_INSTALLED_FONTS.with(|t| *t.borrow_mut() = Arc::new(fonts));
    let out = f();
    TEST_INSTALLED_FONTS.with(|t| *t.borrow_mut() = Default::default());
    out
}

/// The page's font resources: name, `/Subtype`, `/BaseFont`, and whether it is an object of its own.
fn page_fonts_of(doc: &Document) -> Vec<(String, String, String, bool)> {
    let page = &pdfcraft_model::pages(doc)[0];
    let resources = doc.dict(page.dict.get(b"Resources").unwrap()).unwrap();
    let fonts = doc.dict(resources.get(b"Font").unwrap()).unwrap();
    fonts
        .iter()
        .map(|(name, font)| {
            let d = doc.dict(font).unwrap();
            let text = |key: &[u8]| String::from_utf8_lossy(d.name(key).unwrap_or_default()).into_owned();
            (String::from_utf8_lossy(name).into_owned(), text(b"Subtype"), text(b"BaseFont"), matches!(font, Object::Ref(_)))
        })
        .collect()
}

fn edit(doc: &mut Document, text: &str) -> LineEdit {
    let style = BlockStyle { push_below: true, ..Default::default() };
    rewrite_block(doc, 0, 0, Some(text), &style).unwrap()
}

#[test]
fn a_letter_the_font_lacks_comes_from_the_same_font_installed_and_is_embedded() {
    let mut doc = page_in("ABCDEF+Inter-Regular");
    let result = with_installed(true, || edit(&mut doc, "Hello şeker world here"));
    assert_eq!(
        result.fonts,
        vec![FontSubstitute {
            requested: "Inter-Regular".into(),
            used: "Inter-Regular".into(),
            kind: SubstituteKind::SameFontInstalled,
            chars: "ş".into()
        }]
    );
    assert!(!result.fonts[0].kind.differs());
    let fonts = page_fonts_of(&doc);
    assert!(fonts.iter().any(|(_, subtype, base, own)| subtype == "Type0" && base == "Inter-Regular" && *own), "{fonts:?}");
    // The letters the paragraph's font has stay in it.
    let text = text_lines(&doc, 0).unwrap();
    assert_eq!(text.iter().map(|l| l.text.as_str()).collect::<String>().replace(' ', ""), "Helloşekerworldhere");
    assert!(text.iter().any(|l| l.font == "F1"), "{text:?}");
}

#[test]
fn the_same_font_is_embedded_once_and_found_again_after_saving() {
    let mut doc = page_in("ABCDEF+Inter-Regular");
    with_installed(true, || edit(&mut doc, "Hello şeker world here"));
    let mut saved = reopen(&doc);
    let again = with_installed(true, || edit(&mut saved, "Hello şeker ğüzel world here"));
    let type0: Vec<_> = page_fonts_of(&saved).into_iter().filter(|(_, subtype, _, _)| subtype == "Type0").collect();
    assert_eq!(type0.len(), 1, "the embedded face is reused: {type0:?}");
    let programs = saved.scan_objects().filter(|(_, o)| matches!(&**o, Object::Stream(s) if s.dict.get(b"PCFullFont").is_some())).count();
    assert_eq!(programs, 1, "one copy of the program");
    assert!(again.fonts.iter().all(|f| f.kind == SubstituteKind::SameFontInstalled), "{:?}", again.fonts);
}

#[test]
fn a_font_not_installed_takes_the_closest_installed_one_of_its_kind_and_says_so() {
    let mut doc = page_in("ABCDEF+FrutigerLT-Roman");
    let result = with_installed(true, || edit(&mut doc, "Hello şeker world here"));
    assert_eq!(result.fonts.len(), 1, "{:?}", result.fonts);
    let f = &result.fonts[0];
    assert_eq!((f.requested.as_str(), f.used.as_str(), f.kind), ("FrutigerLT-Roman", "Inter-Regular", SubstituteKind::OtherInstalledFont));
    assert!(f.kind.differs());
    let fonts = page_fonts_of(&doc);
    assert!(fonts.iter().all(|(_, _, _, own)| *own), "every font is an object of its own: {fonts:?}");
}

#[test]
fn a_monospaced_font_takes_a_monospaced_stand_in() {
    let mut doc = page_in("ABCDEF+CourierNewPSMT");
    let result = with_installed(true, || edit(&mut doc, "Hello şeker world here"));
    assert_eq!(result.fonts.first().map(|f| (f.used.as_str(), f.kind)), Some(("JetBrainsMono-Regular", SubstituteKind::OtherInstalledFont)));
}

#[test]
fn with_no_installed_font_the_built_in_stand_in_is_used_and_said() {
    let mut doc = page_in("ABCDEF+Inter-Regular");
    let result = with_installed(false, || edit(&mut doc, "Hello şeker world here"));
    assert_eq!(result.fonts.len(), 1, "{:?}", result.fonts);
    assert_eq!((result.fonts[0].kind, result.fonts[0].chars.as_str()), (SubstituteKind::BuiltIn, "ş"));
}

#[test]
fn letters_the_font_has_add_no_font_and_report_nothing() {
    let mut doc = page_in("ABCDEF+Inter-Regular");
    let before = page_fonts_of(&doc);
    let result = with_installed(true, || edit(&mut doc, "Hello wide world here"));
    assert!(result.fonts.is_empty(), "{:?}", result.fonts);
    assert_eq!(page_fonts_of(&doc), before);
}

#[test]
fn rows_a_rewrite_set_a_hair_narrower_or_wider_stay_one_paragraph() {
    // Each run of a rewritten paragraph is scaled to keep its source run's width (`Tz` 99.97,
    // 100.01): read back, the rows are still one paragraph. Rows set really narrower are not.
    let rows = |a: &str, b: &str| {
        format!("BT /F1 10 Tf {a} Tz 1 0 0 1 72 700 Tm (aaaa bbbb cccc) Tj ET BT /F1 10 Tf {b} Tz 1 0 0 1 72 688 Tm (dddd eeee ffff) Tj ET")
    };
    let hair = two_subsets_page(&rows("100.0136", "99.9706"));
    assert_eq!(text_blocks(&hair, 0).unwrap().len(), 1, "{:?}", text_blocks(&hair, 0).unwrap());
    let condensed = two_subsets_page(&rows("100", "80"));
    assert_eq!(text_blocks(&condensed, 0).unwrap().len(), 2);
}

#[test]
fn a_word_continued_in_another_font_object_of_its_face_stays_in_its_row() {
    // "gençli" in one subset, "ğ" in another, "i!" in the first again, each in a text object of
    // its own and touching, as a rewrite writes a word whose letters two subsets hold (a justified
    // row's word spacing set only where there are spaces).
    let content = "BT /F1 10 Tf 0.05 Tw 1 0 0 1 72 700 Tm (Ey gencli) Tj ET BT /F2 10 Tf 0 Tw 1 0 0 1 117.05 700 Tm <0001> Tj ET \
                   BT /F1 10 Tf 0.05 Tw 1 0 0 1 122.05 700 Tm (i! Birinci) Tj ET";
    let doc = two_subsets_page(content);
    let runs = text_lines(&doc, 0).unwrap();
    assert_eq!(runs.len(), 3, "three runs: {runs:?}");
    let blocks = text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    assert_eq!(blocks[0].text.trim(), "Ey gencliği! Birinci");
}

/// `page_in`'s paragraph with its font described as a serif one (`/Flags` 34), as a file's
/// embedded subset of a serif font is.
fn serif_page(base_font: &str) -> Document {
    let doc = page_in(base_font);
    let mut bytes = write_incremental(&doc, &SaveOptions::default()).unwrap();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let font = text.find("/Subtype /TrueType").unwrap();
    let at = font + "/Subtype /TrueType".len();
    bytes.splice(at..at, b" /FontDescriptor << /Type /FontDescriptor /Flags 34 /FontName /X >>".iter().copied());
    // The cross-reference offsets after the font object move; the reader rebuilds them.
    Document::open(Arc::new(bytes)).unwrap()
}

/// Bold on "world": the paragraph's own text, the word set bold.
fn bold_world(doc: &mut Document) -> LineEdit {
    let block = text_blocks(doc, 0).unwrap().remove(0);
    let at = block.editor_text.find("world").unwrap();
    let range = RangeStyle { range: at..at + 5, bold: Some(true), ..Default::default() };
    let style = BlockStyle { ranges: vec![range], push_below: true, ..Default::default() };
    rewrite_block(doc, 0, 0, Some(&block.editor_text), &style).unwrap()
}

/// A word made bold in a font the file has no bold face of takes that font's bold face installed
/// on the computer, embedded, and the edit says so (Dokuman names it beside the formatting row).
#[test]
fn bold_in_a_font_without_its_bold_face_comes_from_the_installed_family_and_is_said() {
    let mut doc = page_in("ABCDEF+Inter-Regular");
    let result = with_installed(true, || bold_world(&mut doc));
    assert_eq!(result.fonts.len(), 1, "{:?}", result.fonts);
    assert_eq!((result.fonts[0].used.as_str(), result.fonts[0].chars.as_str()), ("Inter-SemiBold", "world"), "{:?}", result.fonts);
    let lines = text_lines(&doc, 0).unwrap();
    let word = lines.iter().find(|l| l.text.trim() == "world").expect("the bold word");
    assert_eq!(word.base_font, "Inter-SemiBold", "{lines:?}");
}

/// With no installed font to take, a serif paragraph's bold word is set in the standard serif
/// bold, never a sans-serif one.
#[test]
fn bold_in_a_serif_font_without_its_bold_face_stays_serif() {
    let mut doc = serif_page("ABCDEF+CenturySchoolbook");
    let result = with_installed(false, || bold_world(&mut doc));
    let fonts = page_fonts_of(&doc);
    assert!(fonts.iter().any(|(_, _, base, _)| base == "Times-Bold"), "{fonts:?}");
    assert!(!fonts.iter().any(|(_, _, base, _)| base.starts_with("Helvetica")), "{fonts:?}");
    assert_eq!(result.fonts.first().map(|f| (f.used.as_str(), f.kind)), Some(("Times-Bold", SubstituteKind::BuiltIn)), "{:?}", result.fonts);
}

/// Bold and italic in a standard font the file doesn't embed (a new document's Helvetica) are the
/// standard bold and italic faces, Helvetica-Bold and Helvetica-Oblique, with no font embedded:
/// they were drawn with an installed stand-in (Liberation Sans Bold), embedded whole.
#[test]
fn bold_and_italic_in_a_standard_font_are_its_standard_faces() {
    for (bold, face) in [(true, "Helvetica-Bold"), (false, "Helvetica-Oblique")] {
        let mut doc = page_in("Helvetica");
        let result = with_installed(true, || {
            let block = text_blocks(&doc, 0).unwrap().remove(0);
            let at = block.editor_text.find("world").unwrap();
            let range = if bold {
                RangeStyle { range: at..at + 5, bold: Some(true), ..Default::default() }
            } else {
                RangeStyle { range: at..at + 5, italic: Some(true), ..Default::default() }
            };
            let style = BlockStyle { ranges: vec![range], push_below: true, ..Default::default() };
            rewrite_block(&mut doc, 0, 0, Some(&block.editor_text), &style).unwrap()
        });
        assert!(result.fonts.is_empty(), "nothing stood in: {:?}", result.fonts);
        let lines = text_lines(&doc, 0).unwrap();
        let word = lines.iter().find(|l| l.text.trim() == "world").expect("the restyled word");
        assert_eq!(word.base_font, face, "{lines:?}");
        let fonts = page_fonts_of(&doc);
        assert!(fonts.iter().all(|(_, _, base, _)| base.starts_with("Helvetica")), "{fonts:?}");
    }
}

/// Page `page` of `doc`: the header's drawn text, read through its font, and that font.
fn header_of(doc: &Document, page: usize) -> (String, Dict) {
    let fonts = page_fonts(doc, &pdfcraft_model::pages(doc)[page]);
    let (_, font) = fonts.iter().find(|(name, _)| name.starts_with(b"PCHF")).expect("the header's own font");
    let font = doc.dict(font).unwrap();
    let mark = text_lines(doc, page).unwrap().into_iter().filter(|l| l.font.starts_with("PCHF")).map(|l| l.text).collect::<Vec<_>>();
    (mark.join("|"), font)
}

#[test]
fn a_header_with_turkish_letters_embeds_the_letters_it_uses_once_for_all_pages() {
    let hf = HeaderFooter {
        text: ["Öğrenci çalışma kâğıdı — ĞİŞÇÖÜ".into(), String::new(), String::new(), String::new(), "Sayfa <<1>> / <<n>>".into(), String::new()],
        ..HeaderFooter::default()
    };
    assert_eq!(hf.first_undrawable(), Some('ğ'), "with no font installed");
    let mut doc = fixture();
    let before = streams(&doc, 0);
    with_installed(true, || {
        assert_eq!(hf.first_undrawable(), None);
        add_header_footer(&mut doc, &[0, 1, 2], &hf, false, &cx()).unwrap();
    });
    let doc = reopen(&doc);
    let fonts: Vec<_> = (0..3)
        .map(|page| {
            let (text, font) = header_of(&doc, page);
            assert_eq!(text.replace(' ', ""), format!("Öğrenciçalışmakâğıdı—ĞİŞÇÖÜ|Sayfa{}/3", page + 1));
            font
        })
        .collect();
    assert!(fonts.iter().all(|f| *f == fonts[0]), "one font for every page");
    let program = pdfcraft_fonts::pdf::embedded_sfnt(&doc, &fonts[0]).unwrap();
    assert!(program.len() < 60_000, "only the letters used: {} bytes", program.len());

    // Replaced by one the standard font draws, then taken away: nothing of the font stays.
    let mut doc = doc;
    let plain = HeaderFooter { text: ["Plain".into(), String::new(), String::new(), String::new(), String::new(), String::new()], ..hf.clone() };
    with_installed(true, || add_header_footer(&mut doc, &[0], &plain, true, &cx()).unwrap());
    assert!(!page_fonts(&doc, &pdfcraft_model::pages(&doc)[0]).iter().any(|(name, _)| name.starts_with(b"PCHF")));
    remove_marks(&mut doc, &[0], MarkKind::HeaderFooter).unwrap();
    assert_eq!(streams(&doc, 0), before);
    assert_eq!(header_of(&doc, 1).0.split('|').next_back().unwrap().replace(' ', ""), "Sayfa2/3", "the other pages keep theirs");
}

#[test]
fn a_header_refuses_letters_no_font_has_and_scripts_that_need_shaping() {
    let header = |t: &str| HeaderFooter {
        text: [t.into(), String::new(), String::new(), String::new(), String::new(), String::new()],
        ..HeaderFooter::default()
    };
    with_installed(true, || {
        // An accent typed apart becomes part of its letter.
        let mut doc = fixture();
        add_header_footer(&mut doc, &[0], &header("dag\u{306}"), false, &cx()).unwrap();
        assert_eq!(header_of(&doc, 0).0, "dağ");
        for (text, c) in [("ğ שלום", 'ש'), ("ş 龍", '龍'), ("ı\u{202E}", '\u{202E}')] {
            let mut doc = fixture();
            let error = add_header_footer(&mut doc, &[0], &header(text), false, &cx()).unwrap_err().to_string();
            assert_eq!(error, undrawable_message(c));
            assert!(!doc.is_modified());
        }
    });
}

#[test]
fn page_numbers_can_go_by_the_place_in_the_document() {
    let mut hf = HeaderFooter::default();
    hf.text[1] = "<<1 of n>>".into();
    for (number_by_place, expected) in [(false, ["1 of 3", "2 of 3"]), (true, ["1 of 3", "3 of 3"])] {
        let mut doc = fixture();
        add_header_footer(&mut doc, &[0, 2], &HeaderFooter { number_by_place, ..hf.clone() }, false, &cx()).unwrap();
        for (page, text) in [0, 2].into_iter().zip(expected) {
            assert!(streams(&doc, page).last().unwrap().contains(&format!("({text})")), "{number_by_place} {page}");
        }
        assert_eq!(pages_marked(&doc, MarkKind::HeaderFooter), [0, 2]);
        assert!(pages_marked(&doc, MarkKind::Watermark).is_empty());
    }
    // The last page's number must fit, wherever the page is.
    let last = HeaderFooter { number_by_place: true, start_number: u32::MAX - 1, ..hf };
    assert!(add_header_footer(&mut fixture(), &[2], &last, false, &cx()).is_err());
}
