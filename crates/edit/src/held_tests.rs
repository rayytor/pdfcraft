//! What is read from a page is kept until something it was read from changes (`text/held.rs`).

use super::pull::{book, line};
use crate::text::held::{self, Store};
use pdfcraft_cos::{Dict, ObjRef, Object};
use std::cell::{Cell, RefCell};

thread_local! {
    static KEPT: Store<usize> = const { RefCell::new(Vec::new()) };
}

#[test]
fn a_page_is_read_again_only_when_something_of_it_changes() {
    let mut doc = book(&[&line(700.0, "First page."), &line(700.0, "Second page.")]);
    let reads = Cell::new(0);
    let read = |doc: &pdfcraft_cos::Document| {
        held::page_value(doc, 0, &KEPT, || {
            reads.set(reads.get() + 1);
            Ok(reads.get())
        })
        .unwrap()
    };
    assert_eq!((read(&doc), read(&doc)), (1, 1));
    // The other page's contents, the other page, a new font: none of them is this page's.
    let other = doc.get(ObjRef::new(6, 0)).as_ref().clone();
    doc.set(ObjRef::new(6, 0), other);
    doc.update_dict(ObjRef::new(4, 0), |d| d.set(b"Rotate".to_vec(), Object::Int(90))).unwrap();
    let mut font = Dict::new();
    font.set(b"Type".to_vec(), Object::Name(b"Font".to_vec()));
    doc.add(Object::Dict(font));
    assert_eq!(read(&doc), 1);
    // Its contents, its font, the page tree above it: each says what it shows.
    for (n, changed) in [5, 7, 2].into_iter().enumerate() {
        let same = doc.get(ObjRef::new(changed, 0)).as_ref().clone();
        doc.set(ObjRef::new(changed, 0), same);
        assert_eq!((read(&doc), read(&doc)), (n + 2, n + 2), "object {changed}");
    }
    // Another document is another page.
    assert_eq!(read(&book(&[&line(700.0, "First page."), &line(700.0, "Second page.")])), 5);
}
