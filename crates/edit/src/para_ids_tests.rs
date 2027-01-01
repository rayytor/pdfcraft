//! Paragraph numbers (Dokuman, `text/ids.rs`): a page edited with `BlockStyle::ids` has its
//! paragraphs numbered, and from then on a paragraph is the rows that carry its number.

use super::*;

/// Two paragraphs of two rows each, a wide gap between them, and a heading over them.
const PAGE: &str = "BT /F1 14 Tf 72 740 Td (A heading over the text) Tj ET \
                    BT /F1 11 Tf 72 700 Td (The first paragraph has a first row that reaches the margin) Tj 0 -13 Td (and a second row.) Tj ET \
                    BT /F1 11 Tf 72 650 Td (The second paragraph stands under it with a row of its own) Tj 0 -13 Td (and one more row.) Tj ET";

fn ids(doc: &Document) -> Vec<Option<u64>> {
    text::text_blocks(doc, 0).unwrap().iter().map(|b| b.id).collect()
}

fn texts(doc: &Document) -> Vec<String> {
    text::text_blocks(doc, 0).unwrap().iter().map(|b| b.text.clone()).collect()
}

fn with_ids() -> BlockStyle {
    BlockStyle { push_below: true, ids: true, ..BlockStyle::default() }
}

#[test]
fn an_edit_without_the_switch_writes_no_numbers() {
    let mut doc = text_page(PAGE);
    text::rewrite_block(&mut doc, 0, 1, Some("The first paragraph was typed again."), &BlockStyle { push_below: true, ..BlockStyle::default() })
        .unwrap();
    assert!(ids(&doc).iter().all(Option::is_none));
    assert!(!streams(&doc, 0).join("\n").contains("PCPara"));
}

#[test]
fn an_edit_numbers_every_paragraph_of_its_page_and_they_keep_their_numbers() {
    let mut doc = text_page(PAGE);
    let before = texts(&doc);
    assert_eq!(before.len(), 3, "{before:?}");
    text::rewrite_block(&mut doc, 0, 1, Some("The first paragraph was typed again."), &with_ids()).unwrap();
    let first = ids(&doc);
    assert_eq!(first.len(), 3);
    assert!(first.iter().all(Option::is_some), "{first:?}");
    let distinct: std::collections::HashSet<_> = first.iter().collect();
    assert_eq!(distinct.len(), 3, "each has a number of its own: {first:?}");
    assert_eq!(texts(&doc)[0], before[0]);
    assert_eq!(texts(&doc)[2], before[2]);

    // A second edit, and a save and reopening, leave every number as it is.
    text::rewrite_block(
        &mut doc,
        0,
        1,
        Some("The first paragraph was typed again, and once more with words enough for a second row of it."),
        &with_ids(),
    )
    .unwrap();
    assert_eq!(ids(&doc), first);
    assert_eq!(ids(&reopen(&doc)), first);
    assert_eq!(texts(&reopen(&doc)), texts(&doc));
}

#[test]
fn numbering_writes_nothing_the_second_time() {
    let mut doc = text_page(PAGE);
    text::ids::label_page(&mut doc, 0, None).unwrap();
    let once = streams(&doc, 0);
    text::ids::label_page(&mut doc, 0, None).unwrap();
    assert_eq!(streams(&doc, 0), once);
    // One marker before each run of a row: the heading's, and two for each paragraph.
    assert_eq!(once.join("\n").matches("/PCPara").count(), 5, "{once:?}");
}

#[test]
fn rows_of_one_number_are_one_paragraph_however_far_apart() {
    // The second row stands four rows under the first: guessed, they are two paragraphs.
    let apart = "BT /F1 11 Tf 72 700 Td (The first row of a paragraph that reaches the margin here) Tj ET \
                 BT /F1 11 Tf 72 640 Td (and its second row, far under it.) Tj ET";
    assert_eq!(texts(&text_page(apart)).len(), 2);
    let numbered = "/PCPara <</ID 7>> BDC EMC BT /F1 11 Tf 72 700 Td (The first row of a paragraph that reaches the margin here) Tj ET \
                    /PCPara <</ID 7>> BDC EMC BT /F1 11 Tf 72 640 Td (and its second row, far under it.) Tj ET";
    let doc = text_page(numbered);
    assert_eq!(texts(&doc).len(), 1, "{:?}", texts(&doc));
    assert_eq!(ids(&doc), vec![Some(7)]);
}

#[test]
fn rows_of_different_numbers_are_different_paragraphs_however_close() {
    let close = "BT /F1 11 Tf 72 700 Td (The first row of a paragraph that reaches the margin here) Tj 0 -13 Td (and its second row.) Tj ET";
    assert_eq!(texts(&text_page(close)).len(), 1);
    let numbered = "BT /F1 11 Tf 72 700 Td /PCPara <</ID 7>> BDC EMC (The first row of a paragraph that reaches the margin here) Tj 0 -13 Td \
                    /PCPara <</ID 8>> BDC EMC (and its second row.) Tj ET";
    assert_eq!(ids(&text_page(numbered)), vec![Some(7), Some(8)]);
}

/// One operator that shows text of two paragraphs can carry no number. What an edit elsewhere on the page writes
/// is still its own paragraph's (it was guessed again, on such a page, and joined the one under it).
#[test]
fn a_run_without_a_number_leaves_the_others_theirs() {
    let close = "BT /F1 11 Tf 72 700 Td /PCPara <</ID 7>> BDC EMC (The first row of a paragraph that reaches the margin here) Tj 0 -13 Td \
                 /PCPara <</ID 8>> BDC EMC (and the row of another one under it.) Tj ET \
                 BT /F1 11 Tf 72 500 Td [(Right label) 30000 (Left label)] TJ ET";
    let mut doc = text_page(close);
    assert_eq!(texts(&doc).len(), 4, "{:?}", texts(&doc));
    for text in ["The first row was typed again in this paragraph that reaches it", "Typed once more with a row that is about as wide as it"] {
        text::rewrite_block(&mut doc, 0, 0, Some(text), &with_ids()).unwrap();
        assert_eq!(texts(&doc)[..2], [text, "and the row of another one under it."]);
        assert_eq!(ids(&doc), vec![Some(7), Some(8), None, None]);
    }
}

/// A run with a letter of another font in it says its number again after that letter: where the letter is one that reads
/// as no text, the rest of the row stood without a number once the page was written anew.
#[test]
fn a_row_says_its_number_again_after_a_letter_of_another_font() {
    let mut doc = text_page("BT /F1 11 Tf 72 700 Td (by a vector ) Tj /F1 11 Tf (of length) Tj ( and more) Tj ET");
    assert_eq!(texts(&doc), ["by a vector of length and more"]);
    text::ids::label_page(&mut doc, 0, None).unwrap();
    assert_eq!(streams(&doc, 0).join("\n").matches("/PCPara").count(), 3);
    assert_eq!(texts(&doc), ["by a vector of length and more"]);
}

#[test]
fn a_line_end_typed_in_a_numbered_paragraph_makes_a_paragraph_with_a_new_number() {
    let mut doc = text_page(PAGE);
    text::rewrite_block(&mut doc, 0, 1, Some("The first paragraph was typed again."), &with_ids()).unwrap();
    let first = ids(&doc);
    let style = BlockStyle { paragraphs: true, list_item: true, ..with_ids() };
    text::rewrite_block(&mut doc, 0, 1, Some("The first paragraph\nwas typed again."), &style).unwrap();
    let now = ids(&doc);
    assert_eq!(texts(&doc).len(), 4, "{:?}", texts(&doc));
    assert_eq!(now[0], first[0]);
    assert_eq!(now[1], first[1], "the part before the line end keeps the number");
    assert_eq!(now[3], first[2], "the paragraph under it keeps its own");
    assert!(now[2].is_some() && !first.contains(&now[2]), "the new paragraph has a new one: {now:?}");
}

#[test]
fn deleted_rows_leave_no_marker_behind() {
    let mut doc = text_page(PAGE);
    for text in ["The first paragraph was typed again with many words so that it takes two rows of the page, or more.", "Short.", "Short again."] {
        text::rewrite_block(&mut doc, 0, 1, Some(text), &with_ids()).unwrap();
    }
    let runs: usize = text::text_blocks(&doc, 0).unwrap().iter().map(|b| b.lines.len()).sum();
    assert_eq!(streams(&doc, 0).join("\n").matches("/PCPara").count(), runs);
}

/// On whole files (opt-in: `PARA_IDS_PDFS` names a folder of PDFs, `PARA_IDS_OUT` one to write
/// to): numbering every page leaves each page's paragraphs as they were guessed, text, box and
/// rows, and the numbered file is written out so that its pages can be compared with the
/// original's by a renderer. The files are only read.
#[test]
fn numbering_whole_files_leaves_their_paragraphs_as_they_were() {
    let (Some(from), Some(out)) = (std::env::var_os("PARA_IDS_PDFS"), std::env::var_os("PARA_IDS_OUT")) else {
        return;
    };
    let mut files: Vec<_> =
        std::fs::read_dir(from).unwrap().filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|e| e == "pdf")).collect();
    files.sort();
    let (mut pages, mut numbered, mut differ) = (0usize, 0usize, Vec::new());
    for path in files {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let Ok(mut doc) = Document::open(Arc::new(std::fs::read(&path).unwrap())) else {
            println!("{name}: not opened");
            continue;
        };
        for page in 0..pdfcraft_model::pages(&doc).len() {
            pages += 1;
            let shape =
                |doc: &Document| text::text_blocks(doc, page).map(|b| b.iter().map(|b| (b.text.clone(), b.rect, b.rows.clone())).collect::<Vec<_>>());
            let Ok(before) = shape(&doc) else { continue };
            let mut work = doc.clone();
            if text::ids::label_page(&mut work, page, None).is_err() {
                continue;
            }
            numbered += 1;
            let after = shape(&work).unwrap();
            if after == before {
                doc = work;
            } else {
                let first = before.iter().zip(&after).position(|(a, b)| a != b).unwrap_or(before.len().min(after.len()));
                differ.push(format!(
                    "{name} page {}: {} paragraphs, then {}; first that differs: {:?} / {:?}",
                    page + 1,
                    before.len(),
                    after.len(),
                    before.get(first).map(|b| &b.0),
                    after.get(first).map(|b| &b.0)
                ));
            }
        }
        if let Ok(bytes) = write_incremental(&doc, &SaveOptions::default()) {
            std::fs::write(std::path::Path::new(&out).join(&name), bytes).unwrap();
        }
    }
    println!("{pages} pages, {numbered} numbered, {} regrouped by it", differ.len());
    assert!(differ.is_empty(), "{}", differ.join("\n"));
}
