//! What was read from a page, kept until something the page is read from changes (Dokuman). One
//! edit that flows over several pages asks for the lines, paragraphs, shapes and pictures of each of
//! them many times, and changes one page between two questions: kept by the state of the whole
//! document, all of it was read again after each change.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::thread::LocalKey;

use pdfcraft_content::{Op, Pieces};
use pdfcraft_cos::{ObjRef, Object, ReadState};

use super::{Document, EditError, page_dict};

/// How many pages each store keeps on each thread.
const PAGES: usize = 12;

/// The most objects one page is followed through. A page made of more is kept only while nothing in
/// the document changes.
const MOST_OBJECTS: usize = 20_000;

/// What `T` was read from: the document as it read then, the page, and the objects the page is made of.
pub(crate) struct Entry<T> {
    state: ReadState,
    page: usize,
    made_of: Option<Rc<HashSet<u32>>>,
    value: T,
}

pub(crate) type Store<T> = RefCell<Vec<Entry<T>>>;

/// The objects page `page` is made of, by number: its dictionary and all its content and resources
/// refer to. `None` when there are too many to follow.
fn made_of(doc: &Document, page: &pdfcraft_model::Page) -> Option<HashSet<u32>> {
    let skipped: [&[u8]; 4] = [b"Parent", b"Annots", b"B", b"PieceInfo"];
    let open = page.dict.iter().filter(|(k, _)| !skipped.contains(&k.as_slice())).map(|(_, v)| v.clone()).collect();
    referred_to(doc, open, HashSet::from([page.obj.num]))
}

/// `seen` with every object `open` refers to, directly or through others.
fn referred_to(doc: &Document, mut open: Vec<Object>, mut seen: HashSet<u32>) -> Option<HashSet<u32>> {
    while let Some(o) = open.pop() {
        let held;
        let o = match &o {
            Object::Ref(r) => {
                if !seen.insert(r.num) {
                    continue;
                }
                if seen.len() > MOST_OBJECTS {
                    return None;
                }
                held = doc.get(*r);
                &*held
            }
            o => o,
        };
        let refers = |o: &&Object| matches!(o, Object::Ref(_) | Object::Array(_) | Object::Dict(_) | Object::Stream(_));
        match o {
            Object::Ref(r) => open.push(Object::Ref(*r)),
            Object::Array(list) => open.extend(list.iter().filter(refers).cloned()),
            Object::Dict(d) if matches!(d.name(b"Type"), Some(b"Page" | b"Pages" | b"Catalog")) => {}
            Object::Dict(d) => open.extend(d.iter().filter(|(k, _)| k.as_slice() != b"Parent").map(|(_, v)| v).filter(refers).cloned()),
            Object::Stream(s) => open.extend(s.dict.iter().filter(|(k, _)| k.as_slice() != b"Parent").map(|(_, v)| v).filter(refers).cloned()),
            _ => {}
        }
    }
    Some(seen)
}

impl<T> Entry<T> {
    /// Whether page `page` of `doc` still reads as it did. An object that changed and is none of the
    /// page's is no matter when it is a stream, a font or another page; any other (the page tree, the
    /// document's structure, its layers) may say something about this page too.
    fn holds(&self, doc: &Document, page: usize) -> bool {
        if self.page != page {
            return false;
        }
        if self.state.matches(doc) {
            return true;
        }
        let Some(made_of) = self.made_of.as_ref().filter(|_| self.state.same_trailer(doc)) else { return false };
        let Some(changed) = self.state.changed_in(doc) else { return false };
        changed.iter().all(|r| {
            !made_of.contains(&r.num)
                && match &*doc.get(*r) {
                    Object::Stream(_) => true,
                    Object::Dict(d) => matches!(d.name(b"Type"), Some(b"Page" | b"Font" | b"FontDescriptor")),
                    _ => false,
                }
        })
    }
}

thread_local! {
    /// The objects of the pages followed last.
    static MADE_OF: Store<()> = const { RefCell::new(Vec::new()) };
    /// The operators of the contents parsed last, newest last.
    static PARSED: RefCell<Vec<(Pieces, Rc<Vec<Op>>)>> = const { RefCell::new(Vec::new()) };
}

/// What `read` reads of page `page`, or what it read last while the page is as it was.
pub(crate) fn page_value<T: Clone>(
    doc: &Document,
    page: usize,
    store: &'static LocalKey<Store<T>>,
    read: impl FnOnce() -> Result<T, EditError>,
) -> Result<T, EditError> {
    if let Some(found) = take(doc, page, store) {
        return Ok(found);
    }
    let value = read()?;
    let made_of = match MADE_OF.with(|m| m.borrow().iter().find(|e| e.holds(doc, page)).map(|e| e.made_of.clone())) {
        Some(known) => known,
        None => {
            let made_of = made_of(doc, &page_dict(doc, page)?).map(Rc::new);
            put(&MADE_OF, Entry { state: doc.read_state(), page, made_of: made_of.clone(), value: () });
            made_of
        }
    };
    put(store, Entry { state: doc.read_state(), page, made_of, value: value.clone() });
    Ok(value)
}

fn take<T: Clone>(doc: &Document, page: usize, store: &'static LocalKey<Store<T>>) -> Option<T> {
    store.with(|s| {
        let mut s = s.borrow_mut();
        let at = s.iter().rposition(|e| e.holds(doc, page))?;
        let entry = s.remove(at);
        let value = entry.value.clone();
        s.push(entry);
        Some(value)
    })
}

fn put<T>(store: &'static LocalKey<Store<T>>, entry: Entry<T>) {
    store.with(|s| {
        let mut s = s.borrow_mut();
        if s.len() >= PAGES {
            s.remove(0);
        }
        s.push(entry);
    });
}

/// A font as read, with the objects it is made of as the document had changed them (`None`: as in the file).
pub(crate) type FontEntry<T> = (pdfcraft_cos::SourceIdentity, ObjRef, Vec<(ObjRef, Option<Arc<Object>>)>, T);

/// How many fonts a store keeps on each thread.
const FONTS: usize = 48;

/// What `read` makes of font `font`, or what it made while the font's objects are as they were: every
/// reading of every page that uses it asked for its widths and letters anew.
pub(crate) fn font_value<T: Clone>(
    doc: &Document,
    font: ObjRef,
    store: &'static LocalKey<RefCell<Vec<FontEntry<T>>>>,
    read: impl FnOnce() -> T,
) -> T {
    let source = doc.source_identity();
    let same = |(r, was): &(ObjRef, Option<Arc<Object>>)| match (was, &doc.changed_object(*r)) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    };
    let found =
        store.with(|s| s.borrow().iter().find(|(from, r, parts, _)| *from == source && *r == font && parts.iter().all(same)).map(|e| e.3.clone()));
    if let Some(found) = found {
        return found;
    }
    let value = read();
    if let Some(parts) = referred_to(doc, vec![Object::Ref(font)], HashSet::new()) {
        let parts = parts.into_iter().map(|num| ObjRef::new(num, 0)).map(|r| (r, doc.changed_object(r))).collect();
        store.with(|s| {
            let mut s = s.borrow_mut();
            s.retain(|(from, r, ..)| !(*from == source && *r == font));
            if s.len() >= FONTS {
                s.remove(0);
            }
            s.push((source, font, parts, value.clone()));
        });
    }
    value
}

/// How many contents' operators [`ops`] keeps on each thread, and the most bytes of one it keeps.
const PARSED_KEPT: usize = 6;
const PARSED_BYTES: usize = 4 << 20;

/// The operators of `pieces` ([`Pieces::parse`]), parsed once while the same contents are asked for.
pub(crate) fn ops(pieces: &Pieces) -> Rc<Vec<Op>> {
    let found = PARSED.with(|p| {
        let mut p = p.borrow_mut();
        let at = p.iter().rposition(|(known, _)| known == pieces)?;
        let entry = p.remove(at);
        let ops = entry.1.clone();
        p.push(entry);
        Some(ops)
    });
    if let Some(ops) = found {
        return ops;
    }
    let made = Rc::new(pieces.parse().ops);
    if pieces.byte_len() <= PARSED_BYTES {
        PARSED.with(|p| {
            let mut p = p.borrow_mut();
            if p.len() >= PARSED_KEPT {
                p.remove(0);
            }
            p.push((pieces.clone(), made.clone()));
        });
    }
    made
}
