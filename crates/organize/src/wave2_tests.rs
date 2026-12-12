//! Swapping, interleaving, resizing and splitting pages, in the page tree and the boxes.

use pdfcraft_cos::{Document, Object};

use super::*;
use crate::tests::{annots, fixture, full_roundtrip, labels, open, page_dict};

fn numbers(o: Option<&Object>) -> Vec<f64> {
    o.and_then(Object::as_array).into_iter().flatten().filter_map(Object::as_f64).collect()
}

fn contents(doc: &Document, page: usize) -> String {
    let d = page_dict(doc, page);
    let list = match doc.resolve(d.get(b"Contents").unwrap()).as_array() {
        Some(a) => a.clone(),
        None => vec![d.get(b"Contents").unwrap().clone()],
    };
    list.iter()
        .map(|o| match &*doc.resolve(o) {
            Object::Stream(s) => String::from_utf8_lossy(&s.decoded_within(1 << 20).unwrap()).into_owned(),
            other => panic!("{other:?}"),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A square comment over `rect` on page `i`.
fn comment(doc: &mut Document, i: usize, rect: [f64; 4]) {
    let mut d = pdfcraft_cos::Dict::new();
    d.set(b"Type".to_vec(), Object::name("Annot"));
    d.set(b"Subtype".to_vec(), Object::name("Square"));
    d.set(b"Rect".to_vec(), Object::Array(rect.map(Object::Real).to_vec()));
    let annot = doc.add(Object::Dict(d));
    let page = pages(doc).unwrap()[i].obj;
    doc.update_dict(page, |d| d.set(b"Annots".to_vec(), Object::Array(vec![Object::Ref(annot)]))).unwrap();
}

#[test]
fn swapped_pages_change_places_and_keep_what_they_inherited() {
    let mut doc = open(fixture());
    swap_pages(&mut doc, 2, 0).unwrap();
    let doc = full_roundtrip(&doc);
    assert_eq!(labels(&doc), ["Page 3", "Page 2", "Page 1"]);
    assert_eq!(page_boxes(&doc).unwrap()[2][0], [0.0, 0.0, 300.0, 400.0]);
    assert_eq!(page_rotation(&doc, 2).unwrap(), 90);
    let mut doc = doc;
    assert!(swap_pages(&mut doc, 1, 1).is_err());
    assert_eq!(swap_pages(&mut doc, 0, 3), Err(OrganizeError::NoSuchPage(3)));
}

#[test]
fn interleaving_alternates_and_puts_the_longer_files_rest_at_the_end() {
    let mut two = open(fixture());
    delete_pages(&mut two, &[0]).unwrap();
    let cases: [(bool, bool, &[&str]); 3] = [
        (true, false, &["Page 1", "Page 2", "Page 2", "Page 3", "Page 3"]),
        (true, true, &["Page 1", "Page 3", "Page 2", "Page 2", "Page 3"]),
        (false, false, &["Page 2", "Page 1", "Page 3", "Page 2", "Page 3"]),
    ];
    for (into_three, reverse, expected) in cases {
        let (mut dst, src) = if into_three { (open(fixture()), two.clone()) } else { (two.clone(), open(fixture())) };
        interleave_pages(&mut dst, &src, reverse, FieldConflicts::Rename).unwrap();
        assert_eq!(labels(&full_roundtrip(&dst)), expected);
    }
}

#[test]
fn resizing_fits_and_centres_the_visible_part_with_its_comments() {
    let mut doc = open(fixture());
    let page = pages(&doc).unwrap()[0].obj;
    // Only the 100 × 200 part from (100, 100) shows.
    doc.update_dict(page, |d| d.set(b"CropBox".to_vec(), Object::Array([100.0, 100.0, 200.0, 300.0].map(Object::Real).to_vec()))).unwrap();
    comment(&mut doc, 0, [100.0, 100.0, 150.0, 200.0]);
    let maps = resize_pages(&mut doc, &[0, 0], 400.0, 400.0, true).unwrap();
    assert_eq!(maps, [(0, [2.0, 0.0, 0.0, 2.0, -100.0, -200.0])]);
    let doc = full_roundtrip(&doc);
    assert_eq!(page_boxes(&doc).unwrap()[0], [[0.0, 0.0, 400.0, 400.0]; 5]);
    assert_eq!(numbers(annots(&doc, 0)[0].get(b"Rect")), [100.0, 0.0, 200.0, 200.0]);
    let drawn = contents(&doc, 0);
    assert!(drawn.contains("2 0 0 2 -100 -200 cm") && drawn.contains("(Page 1) Tj") && drawn.trim_end().ends_with('Q'), "{drawn}");
    assert_eq!(page_boxes(&doc).unwrap()[1][0], [0.0, 0.0, 300.0, 400.0]);

    let mut doc = open(fixture());
    assert_eq!(resize_pages(&mut doc, &[1], 50.0, 60.0, false).unwrap(), [(1, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0])]);
    assert_eq!(page_boxes(&doc).unwrap()[1][0], [0.0, 0.0, 50.0, 60.0]);
    assert!(!contents(&doc, 1).contains("cm"), "the content is not touched");
    assert!(resize_pages(&mut doc, &[0], 0.0, 10.0, true).is_err());
    assert_eq!(resize_pages(&mut doc, &[7], 10.0, 10.0, true), Err(OrganizeError::NoSuchPage(7)));
}

#[test]
fn a_split_page_keeps_each_comment_on_its_own_part() {
    // 300 × 400, turned 90°: shown 400 wide and 300 high, with the lower left corner at the top left.
    let mut doc = open(fixture());
    comment(&mut doc, 0, [10.0, 300.0, 50.0, 350.0]);
    let maps = split_page(&mut doc, 0, &[0.25], &[]).unwrap();
    assert_eq!(maps, [[1.0, 0.0, 0.0, 1.0, 0.0, 0.0], [1.0, 0.0, 0.0, 1.0, 0.0, -100.0]]);
    let doc = full_roundtrip(&doc);
    assert_eq!(labels(&doc).len(), 4);
    assert_eq!(page_boxes(&doc).unwrap()[0][0], [0.0, 0.0, 300.0, 100.0]);
    assert_eq!(page_boxes(&doc).unwrap()[1][1], [0.0, 0.0, 300.0, 300.0]);
    assert!(annots(&doc, 0).is_empty());
    assert_eq!(numbers(annots(&doc, 1)[0].get(b"Rect")), [10.0, 200.0, 50.0, 250.0]);
    let mut doc = doc;
    for (v, h) in [(vec![], vec![]), (vec![0.0], vec![]), (vec![], vec![f64::NAN]), (vec![0.001], vec![])] {
        assert!(split_page(&mut doc, 0, &v, &h).is_err(), "{v:?} {h:?}");
    }
    assert_eq!(labels(&doc).len(), 4, "refused before anything changed");
}
