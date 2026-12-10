//! Content comes back from the next page (Dokuman): after text is deleted, the first paragraphs,
//! pictures and shapes of the next page move into the room at the foot of the page, and the rest
//! of the next page moves up.

use super::*;

/// Pages of 600 × 800 with the given content, each with its page number at (300, 40).
fn book(bodies: &[&str]) -> Document {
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

fn line(y: f64, text: &str) -> String {
    format!("BT /T1 10 Tf 1 0 0 1 72 {y} Tm ({text}) Tj ET")
}

/// The text rows of a page with their baselines, top down, without the page number.
fn rows(doc: &Document, page: usize) -> Vec<(String, f64)> {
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
