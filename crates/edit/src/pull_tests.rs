//! Content comes back from the next page (Dokuman): after text is deleted, the first paragraphs,
//! pictures and shapes of the next page move into the room at the foot of the page, and the rest
//! of the next page moves up.

use super::*;

/// Pages of 600 × 800 with the given content, each with its page number at (300, 40).
pub(super) fn book(bodies: &[&str]) -> Document {
    let widths = vec!["500"; 91].join(" ");
    let count = bodies.len();
    let kids: Vec<String> = (0..count).map(|i| format!("{} 0 R", 3 + i)).collect();
    let mut objs: Vec<String> =
        vec!["<< /Type /Catalog /Pages 2 0 R >>".into(), format!("<< /Type /Pages /Kids [{}] /Count {count} >>", kids.join(" "))];
    for i in 0..count {
        objs.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents {} 0 R /Resources << /Font << /T1 {} 0 R >> >> >>",
            3 + count + i,
            3 + 2 * count
        ));
    }
    for (i, body) in bodies.iter().enumerate() {
        let c = format!("{body} BT /T1 10 Tf 1 0 0 1 300 40 Tm ({}) Tj ET", i + 1);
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

pub(super) fn line(y: f64, text: &str) -> String {
    format!("BT /T1 10 Tf 1 0 0 1 72 {y} Tm ({text}) Tj ET")
}

/// The text rows of a page with their baselines, top down, without the page number.
pub(super) fn rows(doc: &Document, page: usize) -> Vec<(String, f64)> {
    let mut rows: Vec<(String, f64)> = text::text_lines(doc, page)
        .unwrap()
        .into_iter()
        .filter(|l| l.text.trim().len() > 2)
        .map(|l| (l.text.trim().to_owned(), l.baseline()[1]))
        .collect();
    rows.sort_by(|a, b| b.1.total_cmp(&a.1));
    rows
}

/// A first page that ends half way down, and a second page of three paragraphs, the second with
/// a rule under it, the third at the foot of the page; the third page is full too.
fn short_first_page() -> Document {
    let second =
        [line(700.0, "Second page first."), line(676.0, "Second page second."), "72 668 m 200 668 l S".into(), line(100.0, "Second page last.")]
            .join(" ");
    let third = [line(700.0, "Third page."), line(100.0, "Third page last.")].join(" ");
    book(&[&line(500.0, "First page text."), &second, &third])
}

#[test]
fn the_first_paragraphs_of_the_next_page_fill_the_room_and_the_rest_moves_up() {
    let mut doc = short_first_page();
    assert!(text::pull_from_next_page(&mut doc, 0).unwrap());
    let doc = reopen(&doc);
    let first = rows(&doc, 0);
    let texts: Vec<&str> = first.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(texts, ["First page text.", "Second page first.", "Second page second."], "{first:?}");
    // Under the page's own text, and as far from each other as they were.
    assert!(first[1].1 < 500.0 - 10.0 && first[1].1 > 440.0, "{first:?}");
    assert!((first[1].1 - first[2].1 - 24.0).abs() < 0.01, "{first:?}");
    // The rule came along, as far under its paragraph as it was.
    assert_eq!(text::page_drawings(&doc, 1).unwrap().len(), 0);
    let stream = streams(&doc, 0).join("\n");
    assert!(stream.contains(" l"), "{stream}");
    // What did not fit stays on its page, moved up to where that page's text began.
    let second = rows(&doc, 1);
    assert_eq!(second.len(), 1, "{second:?}");
    assert_eq!(second[0].0, "Second page last.");
    assert!((second[0].1 - 700.0).abs() < 0.01, "{second:?}");
    // The page numbers stay.
    for page in 0..2 {
        let number = text::text_lines(&doc, page).unwrap().into_iter().find(|l| l.text.trim() == (page + 1).to_string()).expect("the page number");
        assert_eq!(number.baseline(), [300.0, 40.0]);
    }
}

#[test]
fn pulling_again_takes_what_fits_now_and_then_nothing() {
    let mut doc = short_first_page();
    assert!(text::pull_from_next_page(&mut doc, 0).unwrap());
    assert!(text::pull_from_next_page(&mut doc, 0).unwrap());
    let doc = reopen(&doc);
    assert_eq!(rows(&doc, 0).len(), 4);
    assert!(rows(&doc, 1).is_empty());
    let mut doc = doc;
    let before = streams(&doc, 0);
    assert!(!text::pull_from_next_page(&mut doc, 0).unwrap());
    assert_eq!(streams(&doc, 0), before);
}

#[test]
fn a_full_page_takes_nothing() {
    let full = [line(700.0, "First page text."), line(100.0, "First page last.")].join(" ");
    let mut doc = book(&[&full, &line(700.0, "Second page first."), &line(700.0, "Third page.")]);
    let before = (streams(&doc, 0), streams(&doc, 1));
    assert!(!text::pull_from_next_page(&mut doc, 0).unwrap());
    assert_eq!((streams(&doc, 0), streams(&doc, 1)), before);
    // Nor does the last page, which has no page after it.
    assert!(!text::pull_from_next_page(&mut doc, 2).unwrap());
}

#[test]
fn a_page_that_ends_high_above_its_neighbours_ends_short() {
    let full = |n: &str| [line(700.0, n), line(100.0, "Its last line.")].join(" ");
    let doc = book(&[&full("First page."), &full("Second page."), &line(700.0, "The chapter ends."), &full("A new chapter.")]);
    assert!(!text::page_ends_short(&doc, 1).unwrap());
    assert!(text::page_ends_short(&doc, 2).unwrap());
    assert!(!text::page_ends_short(&doc, 3).unwrap());
}

#[test]
fn a_paragraph_alone_gives_its_first_rows_and_goes_on_at_the_top_of_its_page() {
    let names = ["Row one of it.", "Row two of it.", "Row three of it.", "Row four of it.", "Row five of it.", "Row six of it."];
    let paragraph: Vec<String> = names.iter().enumerate().map(|(i, t)| format!("1 0 0 1 72 {} Tm ({t}) Tj", 700 - 12 * i)).collect();
    let second = format!("BT /T1 10 Tf {} ET {}", paragraph.join(" "), line(100.0, "Second page last."));
    let first = [line(700.0, "First page text."), line(160.0, "First page last.")].join(" ");
    let third = [line(700.0, "Third page."), line(100.0, "Third page last.")].join(" ");
    let mut doc = book(&[&first, &second, &third]);
    assert_eq!(text::text_blocks(&doc, 1).unwrap().iter().filter(|b| b.rows.len() == 6).count(), 1, "the six rows are one paragraph");
    assert!(text::pull_from_next_page(&mut doc, 0).unwrap());
    let doc = reopen(&doc);
    let (here, there) = (rows(&doc, 0), rows(&doc, 1));
    let came = here.len() - 2;
    // Some rows came, and neither page has one row alone.
    assert!((2..=4).contains(&came), "{here:?}");
    let texts: Vec<&str> = here[2..].iter().map(|(t, _)| t.as_str()).chain(there.iter().map(|(t, _)| t.as_str())).collect();
    assert_eq!(texts[..6], names, "{here:?} {there:?}");
    // They are under the page's last row, a row apart as they were.
    assert!(here[2].1 < 160.0 - 10.0, "{here:?}");
    assert!((here[2].1 - here[3].1 - 12.0).abs() < 0.01, "{here:?}");
    // The rest goes on where the paragraph began, and what was under it rose with it.
    assert!((there[0].1 - 700.0).abs() < 0.01, "{there:?}");
    assert!((there.last().unwrap().1 - (100.0 + 12.0 * came as f64)).abs() < 0.01, "{there:?}");
    // The rest is one paragraph, and its rows are still rows.
    let rest = text::text_blocks(&doc, 1).unwrap().into_iter().find(|b| b.rows.len() == 6 - came);
    assert!(rest.is_some());
}

#[test]
fn what_overflows_a_page_moves_to_the_top_of_the_next_and_that_page_moves_down() {
    let first =
        [line(700.0, "First page text."), line(140.0, "First page more."), line(100.0, "First page last."), line(60.0, "First page over.")].join(" ");
    let full = |n: &str| [line(700.0, n), line(100.0, "Its last line.")].join(" ");
    let mut doc = book(&[&first, &full("Second page first."), &full("Third page first.")]);
    assert!(text::page_overflows(&doc, 0).unwrap());
    assert!(!text::page_overflows(&doc, 1).unwrap());
    assert!(text::push_to_next_page(&mut doc, 0).unwrap());
    let doc = reopen(&doc);
    let (here, there) = (rows(&doc, 0), rows(&doc, 1));
    assert_eq!(here.len(), 3, "{here:?}");
    assert_eq!(here[2], ("First page last.".to_owned(), 100.0));
    assert!(!text::page_overflows(&doc, 0).unwrap());
    // It stands where the next page began, and that page's own rows are a row or two lower.
    assert_eq!(there[0], ("First page over.".to_owned(), 700.0), "{there:?}");
    let down = 700.0 - there[1].1;
    assert_eq!(there[1].0, "Second page first.");
    assert!((12.0..40.0).contains(&down), "{there:?}");
    assert!((there[2].1 - (100.0 - down)).abs() < 0.01, "{there:?}");
    // Which overflows in turn; a page that does not is left alone.
    assert!(text::page_overflows(&doc, 1).unwrap());
    let mut doc = doc;
    let before = streams(&doc, 0);
    assert!(!text::push_to_next_page(&mut doc, 0).unwrap());
    assert_eq!(streams(&doc, 0), before);
    assert!(text::push_to_next_page(&mut doc, 1).unwrap());
    let doc = reopen(&doc);
    assert_eq!(rows(&doc, 2)[0], ("Its last line.".to_owned(), 700.0));
}

#[test]
fn a_paragraph_that_overflows_is_split_where_the_page_ends() {
    let names = ["Row one of it.", "Row two of it.", "Row three of it.", "Row four of it.", "Row five of it.", "Row six of it."];
    let paragraph: Vec<String> = names.iter().enumerate().map(|(i, t)| format!("1 0 0 1 72 {} Tm ({t}) Tj", 136 - 12 * i)).collect();
    let first = format!("{} {} BT /T1 10 Tf {} ET", line(700.0, "First page text."), line(160.0, "First page more."), paragraph.join(" "));
    let full = |n: &str| [line(700.0, n), line(100.0, "Its last line.")].join(" ");
    let mut doc = book(&[&first, &full("Second page first."), &full("Third page first.")]);
    assert!(text::push_to_next_page(&mut doc, 0).unwrap());
    let doc = reopen(&doc);
    let (here, there) = (rows(&doc, 0), rows(&doc, 1));
    // Rows one to four end no lower than the other pages' last line: they are where they were.
    let stayed: Vec<(&str, f64)> = here[2..].iter().map(|(t, y)| (t.as_str(), *y)).collect();
    assert_eq!(stayed, [(names[0], 136.0), (names[1], 124.0), (names[2], 112.0), (names[3], 100.0)], "{here:?}");
    assert_eq!(there[0], (names[4].to_owned(), 700.0), "{there:?}");
    assert_eq!(there[1], (names[5].to_owned(), 688.0), "{there:?}");
    assert_eq!(there[2].0, "Second page first.");
}

/// A coloured panel that overflows goes to the next page with all of its texts, though without the
/// panel behind them the texts left group otherwise: none stays behind, and none is there twice.
/// The next page's own panel and texts move down together.
#[test]
fn a_panel_that_overflows_takes_all_its_texts_along() {
    let panel = |y: f64| format!("0.8 0.9 1 rg 60 {y} 300 26 re f 0 g");
    let first = [
        line(700.0, "First page text."),
        line(100.0, "First page last."),
        panel(54.0),
        line(70.0, "In the panel."),
        line(58.0, "Also in the panel."),
        line(46.0, "Under the panel."),
    ]
    .join(" ");
    let second = [
        panel(684.0),
        line(700.0, "Second page panel."),
        line(688.0, "More of its panel."),
        line(676.0, "Second page text."),
        line(100.0, "Its last line."),
    ]
    .join(" ");
    let mut doc = book(&[&first, &second, &[line(700.0, "Third page."), line(100.0, "Its last line.")].join(" ")]);
    assert!(text::push_to_next_page(&mut doc, 0).unwrap());
    let doc = reopen(&doc);
    let (here, there) = (rows(&doc, 0), rows(&doc, 1));
    let names = |rows: &[(String, f64)]| rows.iter().map(|(t, _)| t.clone()).collect::<Vec<_>>();
    assert_eq!(names(&here), ["First page text.", "First page last."]);
    assert_eq!(
        names(&there),
        [
            "In the panel.",
            "Also in the panel.",
            "Under the panel.",
            "Second page panel.",
            "More of its panel.",
            "Second page text.",
            "Its last line."
        ]
    );
    assert_eq!(text::painted_paths(&doc, 0).len(), 0);
    let mut panels = text::painted_paths(&doc, 1);
    panels.sort_by(|a, b| b[1].total_cmp(&a[1]));
    // Each panel lies under its two texts as before: its lower edge 4 pt below the second one.
    for (panel, second) in panels.iter().zip([1, 4]) {
        assert!((there[second].1 - panel[1] - 4.0).abs() < 0.01, "{panel:?} {there:?}");
    }
    assert_eq!(panels.len(), 2);
}

/// Whether `page` draws anything dark in the user-space box `r` (pages 600 × 800 at scale 1).
pub(super) fn inks(doc: &Document, page: usize, r: [f64; 4]) -> bool {
    let bytes = write_incremental(doc, &SaveOptions::default()).unwrap();
    let mut renderer = pdfcraft_render::PageRenderer::new(Arc::new(bytes), pdfcraft_render::RenderConfig::default());
    let shown =
        renderer.render(pdfcraft_render::RenderRequest { page, kind: pdfcraft_render::RequestKind::Pixels, scale: 1.0, ..Default::default() });
    assert_eq!((shown.width, shown.height), (600, 800));
    (800 - r[3] as u32..800 - r[1] as u32).any(|y| (r[0] as u32..r[2] as u32).any(|x| shown.rgba[((y * 600 + x) * 4) as usize] < 128))
}

#[test]
fn what_overflows_a_page_clipped_to_its_text_area_shows_on_the_next() {
    // Each page clipped to its text area, as a browser prints one: the last line went below it.
    let area = |body: String| format!("q 60 72 480 660 re W* n {body} Q");
    let first = area([line(700.0, "First page text."), line(100.0, "First page last."), line(60.0, "First page over.")].join(" "));
    let next = |n: &str| area([line(700.0, n), line(100.0, "Its last line.")].join(" "));
    let mut doc = book(&[&first, &next("Second page first."), &next("Third page first.")]);
    assert!(!inks(&doc, 0, [72.0, 58.0, 200.0, 70.0]), "the line under the text area is hidden");
    assert!(text::push_to_next_page(&mut doc, 0).unwrap());
    let doc = reopen(&doc);
    assert_eq!(rows(&doc, 1)[0], ("First page over.".to_owned(), 700.0));
    assert!(inks(&doc, 1, [72.0, 698.0, 200.0, 710.0]), "at the top of the next page it shows");
    let own = rows(&doc, 1)[1].clone();
    assert_eq!(own.0, "Second page first.");
    assert!(inks(&doc, 1, [72.0, own.1 - 1.0, 200.0, own.1 + 6.0]), "and that page's own first line, moved down, still does: {own:?}");
}

/// A column of `count` rows from y = 700 down, 12 apart, at `x`; each row says which it is.
pub(super) fn column(x: u32, name: &str, count: usize) -> String {
    let mut out = format!("BT /T1 10 Tf 12 TL {x} 700 Td ");
    for i in 0..count {
        out.push_str(&format!("({name} r{i:02}) Tj T* "));
    }
    out + "ET"
}

fn every_row(doc: &Document, pages: usize) -> Vec<String> {
    let mut all: Vec<String> = (0..pages).flat_map(|p| rows(doc, p).into_iter().map(|(t, _)| t)).collect();
    all.sort();
    all
}

/// Text that no longer fits at the foot of a column flows to the top of the next column, and
/// what no longer fits at the foot of the right column to the top of the next page's left
/// column, page after page, until it fits; nothing is lost and nothing stays below the others.
#[test]
fn the_foot_of_a_column_flows_to_the_next_column_and_the_next_page() {
    let full = |p: usize| format!("{} {}", column(50, &format!("L{p}"), 51), column(320, &format!("R{p}"), 51));
    let first = format!("{} {}", column(50, "L0", 56), column(320, "R0", 51));
    let last = format!("{} {}", column(50, "L3", 8), column(320, "R3", 8));
    let mut doc = book(&[&first, &full(1), &full(2), &last]);
    let before = every_row(&doc, 4);
    assert!(text::page_overflows(&doc, 0).unwrap());
    assert!(text::push_to_next_page(&mut doc, 0).unwrap());
    let doc = reopen(&doc);
    assert_eq!(every_row(&doc, 4), before, "text was lost or made up");
    for page in 0..3 {
        assert!(!text::page_overflows(&doc, page).unwrap(), "page {page} still overflows");
        for (t, y) in rows(&doc, page) {
            assert!(y > 90.0, "{t} is at {y} on page {page}");
        }
    }
    // The foot of page 1's left column is now the top of its right column.
    let top_right: Vec<String> = rows(&doc, 0).into_iter().filter(|(t, _)| t.starts_with('L')).map(|(t, _)| t).collect();
    assert!(top_right.len() > 51, "{top_right:?}");
}

/// A last page whose columns overflow flows on to a blank page made for it (the first column of
/// the page, from where this page's first column begins).
#[test]
fn the_foot_of_the_last_column_flows_to_a_blank_page() {
    let first = format!("{} {}", column(50, "L0", 62), column(320, "R0", 51));
    let mut doc = book(&[&first, ""]);
    let before = every_row(&doc, 2);
    assert!(text::push_to_next_page(&mut doc, 0).unwrap());
    let doc = reopen(&doc);
    assert_eq!(every_row(&doc, 2), before);
    let there = rows(&doc, 1);
    assert!(!there.is_empty() && there.iter().all(|(t, _)| t.starts_with('R')), "{there:?}");
    assert!((there[0].1 - 700.0).abs() < 1.0 && !text::page_overflows(&doc, 0).unwrap(), "{there:?}");
}

/// Several paragraphs taken off a page in one pass leave the others where they stand, as emptying
/// each of them one after the other does (what lies under them does not move up).
#[test]
fn delete_blocks_takes_paragraphs_off_in_one_pass_and_leaves_the_others() {
    let content =
        [line(700.0, "First paragraph."), line(600.0, "Second paragraph."), line(500.0, "Third paragraph."), line(400.0, "Fourth paragraph.")]
            .join(" ");
    let mut doc = book(&[&content]);
    let before = rows(&doc, 0);
    assert_eq!(before.len(), 4, "{before:?}");
    let blocks = text::text_blocks(&doc, 0).unwrap();
    let wanted: Vec<usize> =
        blocks.iter().enumerate().filter(|(_, b)| b.text.starts_with("First") || b.text.starts_with("Third")).map(|(i, _)| i).collect();
    assert_eq!(wanted.len(), 2);
    text::delete_blocks(&mut doc, 0, &wanted).unwrap();
    let doc = reopen(&doc);
    assert_eq!(rows(&doc, 0), vec![before[1].clone(), before[3].clone()]);
}

#[test]
fn a_pull_that_stops_at_a_paragraph_leaves_it_and_what_follows_where_they_are() {
    // The second page opens with "Second page first." (what was there before text was pushed on
    // to it); only what lies above that paragraph may come back.
    let mut doc = short_first_page();
    assert_eq!(text::first_band_start(&doc, 1).unwrap().as_deref(), Some("Second page first."));
    assert!(!text::pull_from_next_page_until(&mut doc, 0, "Second page first.").unwrap());
    assert_eq!(rows(&reopen(&doc), 0).len(), 1);
    // A paragraph that stops the pull one band later lets the first band come over.
    let mut doc = short_first_page();
    assert!(text::pull_from_next_page_until(&mut doc, 0, "Second page second.").unwrap());
    let doc = reopen(&doc);
    let first: Vec<String> = rows(&doc, 0).into_iter().map(|(t, _)| t).collect();
    assert!(first.iter().any(|t| t == "Second page first."), "{first:?}");
    assert!(!first.iter().any(|t| t == "Second page second."), "{first:?}");
    // Without such a paragraph the pull is the ordinary one.
    let mut doc = short_first_page();
    assert!(text::pull_from_next_page_until(&mut doc, 0, "Nothing opens so").unwrap());
}

/// The fullest page of a document (Dokuman): its last row is lower than the pages around it end,
/// and was so before anything was typed. Told how low the page went, a push leaves that row
/// where it is, and moves only what typing sent lower still.
#[test]
fn the_last_row_of_the_fullest_page_stays_when_typing_did_not_move_it() {
    let fullest = [line(700.0, "Second page first."), line(130.0, "Second page more."), line(86.0, "Second page last.")].join(" ");
    let full = |n: &str| [line(700.0, n), line(100.0, "Its last line.")].join(" ");
    let pages = |second: &str| book(&[&full("First page first."), second, &full("Third page first.")]);
    let mut doc = pages(&fullest);
    let lowest = text::page_lowest(&doc, 1).unwrap().unwrap();
    assert!((80.0..86.0).contains(&lowest), "{lowest}");
    // By the pages around alone its last row overflows.
    assert!(text::page_overflows(&doc, 1).unwrap());
    let before = streams(&doc, 1);
    assert!(!text::push_to_next_page_from(&mut doc, 1, Some(lowest)).unwrap());
    assert_eq!(streams(&doc, 1), before);

    // A row typing sent lower than that moves on, and it alone.
    let longer = format!("{fullest} {}", line(60.0, "Second page over."));
    let mut doc = pages(&longer);
    assert!(text::push_to_next_page_from(&mut doc, 1, Some(lowest)).unwrap());
    let doc = reopen(&doc);
    let (here, there) = (rows(&doc, 1), rows(&doc, 2));
    assert_eq!(here.last().unwrap(), &("Second page last.".to_owned(), 86.0), "{here:?}");
    assert_eq!(there[0].0, "Second page over.", "{there:?}");
}

/// A paste of more than a page (Dokuman): the paragraph goes on far below the page's foot. Moved
/// on page by page, what it pushed down goes more than a page under the next page's foot, and
/// that too moves on: no row is lost, each is on a page once.
#[test]
fn a_paragraph_longer_than_a_page_moves_on_with_all_that_was_under_it() {
    let names: Vec<String> = (0..140).map(|i| format!("Pasted row {i} here.")).collect();
    let paragraph: Vec<String> = names.iter().enumerate().map(|(i, t)| format!("1 0 0 1 72 {} Tm ({t}) Tj", 680 - 12 * i as i64)).collect();
    let first = format!("{} BT /T1 10 Tf {} ET", line(700.0, "First page text."), paragraph.join(" "));
    let full = |n: &str, m: &str| [line(700.0, n), line(400.0, m), line(100.0, "Its last line.")].join(" ");
    let mut doc =
        book(&[&first, &full("Second page first.", "Second page middle."), &full("Third page first.", "Third page middle."), "", "", "", ""]);
    for page in 0..6 {
        text::push_to_next_page(&mut doc, page).unwrap();
        doc = reopen(&doc);
    }
    let mut seen: Vec<String> = Vec::new();
    for page in 0..7 {
        seen.extend(rows(&doc, page).into_iter().filter(|(_, y)| (0.0..800.0).contains(y)).map(|(t, _)| t));
    }
    let mut wanted: Vec<String> = names.clone();
    wanted.extend(
        [
            "First page text.",
            "Second page first.",
            "Second page middle.",
            "Its last line.",
            "Third page first.",
            "Third page middle.",
            "Its last line.",
        ]
        .map(String::from),
    );
    seen.sort();
    wanted.sort();
    let missing: Vec<&String> = wanted.iter().filter(|w| seen.iter().filter(|s| s == w).count() < wanted.iter().filter(|o| o == w).count()).collect();
    let extra: Vec<&String> = seen.iter().filter(|s| seen.iter().filter(|o| o == s).count() > wanted.iter().filter(|w| w == s).count()).collect();
    assert_eq!(seen, wanted, "missing {missing:?}, extra {extra:?}");
}

/// A table pushed down under the page's foot by a long paste moves on whole: its cells were
/// taken off one by one, the cells left read as one paragraph once one had gone, and that one
/// stayed behind under the page's foot, where nothing shows it.
#[test]
fn a_table_pushed_under_the_foot_moves_on_and_leaves_nothing_behind() {
    let names: Vec<String> = (0..120).map(|i| format!("Pasted row {i} here.")).collect();
    let paragraph: Vec<String> = names.iter().enumerate().map(|(i, t)| format!("1 0 0 1 72 {} Tm ({t}) Tj", 680 - 12 * i as i64)).collect();
    let first = format!("{} BT /T1 10 Tf {} ET", line(700.0, "First page text."), paragraph.join(" "));
    let cells: Vec<String> =
        (0..4).map(|r| format!("1 0 0 1 161 {} Tm [({}) -9000 (7.{r}) -14000 (5.{r})] TJ", 272.0 - 11.5 * r as f64, r + 1)).collect();
    let table = format!(
        "BT /T1 12 Tf 1 0 0 1 318 312 Tm (Earnings in billions) Tj 1 0 0 1 132 286 Tm (2022 Quarter) Tj 1 0 0 1 250 286 Tm (Operating Earnings) Tj 1 0 0 1 387 298 Tm (GAAP Earnings We) Tj 1 0 0 1 381 286 Tm (are Required to Report) Tj ET 318 309 103 0.5 re f 132 283 63 0.5 re f 250 283 105 0.5 re f 381 283 110 0.5 re f BT /T1 10 Tf {} ET",
        cells.join(" ")
    );
    let second = [line(700.0, "Second page first."), table, line(200.0, "Second page last.")].join(" ");
    let mut doc = book(&[&first, &second, "", "", "", ""]);
    for page in 0..5 {
        text::push_to_next_page(&mut doc, page).unwrap();
        doc = reopen(&doc);
    }
    let mut seen: Vec<String> = Vec::new();
    for page in 0..6 {
        let all = rows(&doc, page);
        let low: Vec<&(String, f64)> = all.iter().filter(|(_, y)| *y < 0.0).collect();
        assert!(low.is_empty(), "page {}: left under the foot: {low:?}", page + 1);
        seen.extend(all.into_iter().map(|(t, _)| t));
    }
    for cell in ["2022 Quarter", "Operating Earnings", "GAAP Earnings We", "are Required to Report", "Second page last.", "Pasted row 119 here."] {
        assert_eq!(seen.iter().filter(|s| s.contains(cell)).count(), 1, "{cell}: {seen:?}");
    }
}

/// Empty rows typed after a page's last paragraph (Enter pressed 200 times in a new document)
/// are rows of its text: what is typed under them overflows the page and moves on to the top of
/// the next one, and the empty rows that no longer fit go. The page only counted the rows with
/// letters, never overflowed, and what was typed under the empty rows was left 2 000 points
/// under the page's foot, where nothing shows it.
#[test]
fn what_is_typed_under_empty_rows_past_the_foot_moves_on() {
    let blank = "/PCBlank BMC EMC ".repeat(200);
    let first = format!("BT /T1 10 Tf 12 TL 1 0 0 1 72 700 Tm (Start line.) Tj {blank}ET {}", line(700.0 - 12.0 * 201.0, "End line."));
    let full = |n: &str| [line(700.0, n), line(100.0, "Its last line.")].join(" ");
    let mut doc = book(&[&first, &full("Second page first.")]);
    let start = text::text_blocks(&doc, 0).unwrap().into_iter().find(|b| b.editor_text.starts_with("Start")).unwrap();
    assert_eq!(end_rows(&start.editor_text), 200.0);
    assert!(text::page_overflows(&doc, 0).unwrap());
    assert!(text::push_to_next_page(&mut doc, 0).unwrap());
    let doc = reopen(&doc);
    let (here, there) = (rows(&doc, 0), rows(&doc, 1));
    assert_eq!(here, vec![("Start line.".to_owned(), 700.0)], "{here:?}");
    assert_eq!(there[0], ("End line.".to_owned(), 700.0), "{there:?}");
    assert_eq!(there[1].0, "Second page first.", "{there:?}");
    // The empty rows left on the page end above its foot, and nothing overflows it any more.
    let start = text::text_blocks(&doc, 0).unwrap().into_iter().find(|b| b.editor_text.starts_with("Start")).unwrap();
    let kept = end_rows(&start.editor_text);
    assert!((30.0..60.0).contains(&kept), "{kept} empty rows kept");
    assert!(!text::page_overflows(&doc, 0).unwrap());
}

/// Empty rows alone that go past the page's foot move nothing on: Enter pressed again and again
/// at the end of a page's last paragraph adds no page.
#[test]
fn empty_rows_alone_past_the_foot_do_not_overflow() {
    let blank = "/PCBlank BMC EMC ".repeat(200);
    let first = format!("BT /T1 10 Tf 12 TL 1 0 0 1 72 700 Tm (Start line.) Tj {blank}ET");
    let doc = book(&[&first, &[line(700.0, "Second page first."), line(100.0, "Its last line.")].join(" ")]);
    assert!(!text::page_overflows(&doc, 0).unwrap());
}

fn end_rows(text: &str) -> f64 {
    text[text.trim_end().len()..].matches('\n').count() as f64
}

/// A form to fill in (a page with form fields) keeps what is on it: nothing overflows it, moves on
/// from it or comes to it from the page after. A line end typed in a box list of a tax form moved
/// the page's footer to the top of the next page, and the next page's boxes moved under its fields.
#[test]
fn nothing_flows_onto_or_off_a_form() {
    let first =
        [line(700.0, "First page text."), line(140.0, "First page more."), line(100.0, "First page last."), line(60.0, "First page over.")].join(" ");
    let full = |n: &str| [line(700.0, n), line(100.0, "Its last line.")].join(" ");
    let mut doc = book(&[&first, &full("Second page first."), &full("Third page first.")]);
    assert!(text::page_overflows(&doc, 0).unwrap());
    let mut field = pdfcraft_cos::Dict::new();
    field.set(b"Type".to_vec(), Object::name("Annot"));
    field.set(b"Subtype".to_vec(), Object::name("Widget"));
    field.set(b"Rect".to_vec(), Object::Array([72, 600, 200, 620].map(Object::Int).to_vec()));
    let field = doc.add(Object::Dict(field));
    let page = pdfcraft_model::pages(&doc)[0].clone();
    doc.update_dict(page.obj, |d| d.set(b"Annots".to_vec(), Object::Array(vec![Object::Ref(field)]))).unwrap();
    assert!(!text::page_overflows(&doc, 0).unwrap());
    let before = (streams(&doc, 0), streams(&doc, 1));
    assert!(!text::push_to_next_page(&mut doc, 0).unwrap());
    assert!(!text::pull_from_next_page(&mut doc, 0).unwrap());
    assert_eq!((streams(&doc, 0), streams(&doc, 1)), before);
}

/// The rule over the page number (Dokuman), the lowest thing the page draws over it, belongs to
/// the footer: it does not overflow the page and does not move on. A paper's page that got one row
/// too many moved its rule on, whose page then overflowed by its own, and so on to the last page.
#[test]
fn the_rule_over_the_page_number_stays_when_text_moves_on() {
    let rule = "72 56 m 528 56 l S";
    let body = |n: &str| [line(700.0, n), line(100.0, "Its last line."), rule.into()].join(" ");
    let over = [line(700.0, "First page."), line(100.0, "Its last line."), line(76.0, "One row too many."), rule.into()].join(" ");
    let mut doc = book(&[&over, &body("Second page."), &line(700.0, "Third page."), &body("Fourth page.")]);
    // The page goes as low as its text.
    let lowest = text::page_lowest(&doc, 1).unwrap().unwrap();
    assert!((90.0..100.0).contains(&lowest), "{lowest}");
    assert!(!text::page_overflows(&doc, 1).unwrap());
    assert!(text::push_to_next_page_from(&mut doc, 0, Some(lowest)).unwrap());
    let doc = reopen(&doc);
    assert!(rows(&doc, 1).iter().any(|(t, _)| t == "One row too many."));
    for page in 0..2 {
        let rules: Vec<[f64; 4]> = text::page_drawings(&doc, page).unwrap().into_iter().map(|d| d.rect).collect();
        assert_eq!(rules, [[72.0, 56.0, 528.0, 56.0]], "page {}", page + 1);
    }
}

/// Two paragraphs of a full page joined (Dokuman): what lies under them moves by the rows really
/// gained, so the page's last row stays over the page number. Moved down by all the rows the
/// first one grew by, it went under the number and did not come back up with the rest.
#[test]
fn a_join_on_a_full_page_leaves_its_last_row_over_the_page_number() {
    let body = [
        line(160.0, "aaaaa aaaaa aaaaa aaaaa aaaaa aaaaa aaaaa"),
        line(148.0, "bbbbb bbbbb."),
        "BT /T1 10 Tf 1 0 0 1 90 130 Tm (ccccc ccccc ccccc ccccc ccccc ccccc) Tj 1 0 0 1 72 118 Tm (ddddd ddddd ddddd ddddd ddddd ddddd ddddd) Tj 1 0 0 1 72 106 Tm (eeeee eeeee ddddd ddddd ddddd eeeee eeeee) Tj 1 0 0 1 72 94 Tm (fffff fffff.) Tj ET".into(),
        line(76.0, "The middle row under it."),
        line(60.0, "The very last row."),
    ]
    .join(" ");
    let mut doc = book(&[&body, &line(700.0, "Second page."), &line(700.0, "Third page.")]);
    let blocks = text::text_blocks(&doc, 0).unwrap();
    let at = |opens: &str| blocks.iter().position(|b| b.reflow_text.starts_with(opens)).unwrap_or_else(|| panic!("{opens} in {blocks:?}"));
    let (kept, gone) = (at("aaaaa"), at("ccccc"));
    let joined = format!("{}{}", blocks[kept].reflow_text, blocks[gone].reflow_text);
    let style = text::BlockStyle { push_below: true, ..Default::default() };
    assert!(text::rewrite_joined(&mut doc, 0, &[gone], kept, &joined, &style).unwrap().is_some());
    let now = rows(&reopen(&doc), 0);
    let baseline = |t: &str| now.iter().find(|(r, _)| r == t).unwrap_or_else(|| panic!("{t} in {now:?}")).1;
    let (last, middle) = (baseline("The very last row."), baseline("The middle row under it."));
    assert!((middle - last - 16.0).abs() < 0.01, "{now:?}");
    assert!(last >= 60.0 - 0.01, "{now:?}");
}

/// Pages set as a whole (Dokuman): one with a drawn figure, one with footnotes under a short rule.
/// Text does not flow off or onto them. Tables, underlines and small signs make no such page.
#[test]
fn a_page_with_a_figure_or_footnotes_is_laid_out() {
    let small = |y: f64, t: &str| format!("BT /T1 8 Tf 1 0 0 1 72 {y} Tm ({t}) Tj ET");
    let text = [line(700.0, "The text of the page goes on here."), line(400.0, "And here it ends.")].join(" ");
    let laid_out = |more: &str| text::page_is_laid_out(&book(&[&format!("{text} {more}")]), 0).unwrap();
    assert!(!laid_out(""));
    assert!(!laid_out("72 300 m 400 300 l S 72 280 m 400 280 l S 72 280 m 72 300 l S 100 200 80 20 re f"), "a table");
    assert!(!laid_out("60 500 m 62 503 66 503 68 500 c f"), "a bullet");
    assert!(laid_out("100 300 m 120 330 160 330 180 300 c S"), "a curve");
    assert!(laid_out("0.1 0 0 0.1 0 0 cm 1000 3000 m 1500 3400 l S"), "a slanted line");
    let notes = format!("72 130 m 200 130 l S {}", small(118.0, "1 The note under the text."));
    assert!(laid_out(&notes), "footnotes");
    assert!(!laid_out(&format!("72 130 m 200 130 l S {}", line(118.0, "Text of the same size."))), "a rule between texts");
}
