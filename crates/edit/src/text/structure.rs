//! Which tagged paragraph each marked-content sequence of a page is part of, from the document's
//! structure tree (ISO 32000-2 §14.7.5): a page's `/StructParents` names its entry in the
//! `/ParentTree`, an array of the structure elements its marked-content identifiers (`/MCID`)
//! belong to.
//!
//! The tag on the content itself is not enough. InDesign marks every word of a paragraph `/P` in
//! the content stream, each with its own `/MCID`, while the structure tree makes each of them a
//! `/Span` of one `/P` element (Dokuman: a maths book whose paragraphs read as one word each).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use pdfcraft_cos::{Dict, Document, ObjRef, Object, SourceIdentity};

/// Structure types that are a paragraph of their own, as [`super::interp`] reads content tags.
const PARAGRAPHS: [&[u8]; 11] = [b"P", b"H", b"H1", b"H2", b"H3", b"H4", b"H5", b"H6", b"LI", b"TD", b"TH"];
/// The paragraph types that hold a line of text, in which a frame can be anchored.
const HOSTS: [&[u8]; 8] = [b"P", b"H", b"H1", b"H2", b"H3", b"H4", b"H5", b"H6"];
/// Structure types that only group what they hold (ISO 32000-2 §14.8.4), looked through on the
/// way from a paragraph to the paragraph it is anchored in.
const GROUPING: [&[u8]; 8] = [b"Sect", b"Div", b"Span", b"NonStruct", b"Art", b"Part", b"Document", b"Private"];
/// How deep a number tree or a structure element's parents are followed.
const MAX_DEPTH: usize = 32;
/// The most marked-content identifiers one page's array is read for.
const MAX_MCIDS: usize = 200_000;
/// Scope numbers from the structure tree are kept apart from the operator indexes other scopes
/// use.
const STRUCTURE: usize = 1 << 40;
/// How many references in a row are followed from one object to the next, as [`Document::resolve`]
/// follows them.
const MAX_HOPS: usize = 32;
/// How many pages' scopes are kept ([`Kept`]).
const KEPT_PAGES: usize = 32;

/// One page's scopes as last read, and what they were read from.
struct Remembered {
    source: SourceIdentity,
    /// The document's `/Root` then.
    root: Option<ObjRef>,
    /// The page's `/StructParents`.
    key: i64,
    /// Every object the reading went through, none of them edited then. The scopes hold for as
    /// long as none of them is.
    read: Vec<u32>,
    scopes: Arc<HashMap<i64, usize>>,
}

/// The scopes of the pages read last, newest last.
///
/// A page's lines are read anew after every change to the document, several times over for one
/// typed letter, and each reading asked the structure tree again. An edit of a page's text does
/// not touch that tree, and a book can keep it in tables that are costly to go through (Dokuman:
/// a physics book whose parent tree writes every page's array, some 6000 identifiers each,
/// inside its leaves, 32 pages a leaf: 100 ms a reading at page 105 and 300 ms at page 400, a
/// second and more for one typed letter). What a reading went through is noted, and its scopes
/// are given again until one of those objects is edited.
#[derive(Default)]
struct Kept(Vec<Remembered>);

impl Kept {
    /// The scopes kept for `key` of `doc`, when everything they were read from is still unedited.
    fn find(&mut self, doc: &Document, key: i64) -> Option<Arc<HashMap<i64, usize>>> {
        let (source, root) = (doc.source_identity(), doc.root());
        let at = self.0.iter().position(|r| r.key == key && r.root == root && r.source == source && !r.read.iter().any(|n| doc.is_edited(*n)))?;
        let entry = self.0.remove(at);
        let scopes = entry.scopes.clone();
        self.0.push(entry);
        Some(scopes)
    }

    fn keep(&mut self, doc: &Document, key: i64, read: Vec<u32>, scopes: Arc<HashMap<i64, usize>>) {
        let (source, root) = (doc.source_identity(), doc.root());
        self.0.retain(|r| !(r.key == key && r.root == root && r.source == source));
        if self.0.len() >= KEPT_PAGES {
            self.0.remove(0);
        }
        self.0.push(Remembered { source, root, key, read, scopes });
    }
}

/// Kept for every thread: a typed letter is worked out on a thread of its own.
static KEPT: Mutex<Kept> = Mutex::new(Kept(Vec::new()));

/// For each `/MCID` of the page whose structure element is, or is inside, a paragraph element:
/// a scope number naming that paragraph element. Empty for an untagged page.
pub(super) fn paragraph_scopes(doc: &Document, page: &Dict) -> Arc<HashMap<i64, usize>> {
    scopes_kept_in(&KEPT, doc, page)
}

/// [`paragraph_scopes`], kept in and given from `kept`.
fn scopes_kept_in(kept: &Mutex<Kept>, doc: &Document, page: &Dict) -> Arc<HashMap<i64, usize>> {
    let Some(key) = page.get(b"StructParents").and_then(|o| doc.resolve(o).as_int()) else { return Arc::default() };
    // A lock another thread panicked under: the scopes are read as if none were kept.
    if let Some(scopes) = kept.lock().ok().and_then(|mut k| k.find(doc, key)) {
        return scopes;
    }
    let mut read = HashSet::new();
    let scopes = Arc::new(read_scopes(doc, key, &mut read));
    // Scopes read from an edited object hold only until its next edit, which nothing here
    // could tell from this one: they are not kept. Nor are those of a file whose catalog is
    // written in its trailer, where a change of it would be no object's edit.
    if doc.root().is_some()
        && !read.iter().any(|n| doc.is_edited(*n))
        && let Ok(mut k) = kept.lock()
    {
        k.keep(doc, key, read.into_iter().collect(), scopes.clone());
    }
    scopes
}

/// An object as it stands in the object that holds it, or fetched by reference.
enum Held<'a> {
    Direct(&'a Object),
    Fetched(Arc<Object>),
}

impl std::ops::Deref for Held<'_> {
    type Target = Object;

    fn deref(&self) -> &Object {
        match self {
            Held::Direct(o) => o,
            Held::Fetched(o) => o,
        }
    }
}

/// `o` with references followed, as [`Document::resolve`] does, and every object passed on the
/// way noted in `read`. Nothing is copied: the parent tree's nodes can hold hundreds of thousands
/// of identifiers each.
fn follow<'a>(doc: &Document, o: &'a Object, read: &mut HashSet<u32>) -> Held<'a> {
    let Object::Ref(r) = o else { return Held::Direct(o) };
    read.insert(r.num);
    let mut held = doc.get(*r);
    for _ in 0..MAX_HOPS {
        let Object::Ref(r) = &*held else { break };
        read.insert(r.num);
        held = doc.get(*r);
    }
    Held::Fetched(held)
}

/// The scopes of the page whose `/StructParents` is `key`, read from the structure tree, with
/// every object gone through noted in `read`.
fn read_scopes(doc: &Document, key: i64, read: &mut HashSet<u32>) -> HashMap<i64, usize> {
    let mut scopes = HashMap::new();
    let Some(root) = doc.trailer().get(b"Root") else { return scopes };
    let root = follow(doc, root, read);
    let Some(tree) = root.as_dict().and_then(|d| d.get(b"StructTreeRoot")) else { return scopes };
    let tree = follow(doc, tree, read);
    let Some(tree) = tree.as_dict() else { return scopes };
    let roles = tree.get(b"RoleMap").map(|o| follow(doc, o, read));
    let none = Dict::new();
    let roles = roles.as_ref().and_then(|r| r.as_dict()).unwrap_or(&none);
    let Some(parents) = tree.get(b"ParentTree").and_then(|o| number_tree_get(doc, o, key, 0, read)) else { return scopes };
    let elements = follow(doc, &parents, read);
    let Some(elements) = elements.as_array() else { return scopes };
    let mut found: HashMap<u32, Option<usize>> = HashMap::new();
    for (mcid, element) in elements.iter().enumerate().take(MAX_MCIDS) {
        let Object::Ref(r) = element else { continue };
        let scope = match found.get(&r.num) {
            Some(scope) => *scope,
            None => {
                let scope = paragraph_of(doc, element, roles, read);
                found.insert(r.num, scope);
                scope
            }
        };
        if let (Some(scope), Ok(mcid)) = (scope, i64::try_from(mcid)) {
            scopes.insert(mcid, scope);
        }
    }
    scopes
}

/// The paragraph element `element` is or is inside, as a scope number.
///
/// A paragraph set inside another paragraph's text is part of that paragraph. InDesign tags a
/// text frame anchored in a line that way: a `/Sect` (its "Story") among the kids of the
/// paragraph's `/P`, with a `/P` of its own. A symbol set as such a frame (Dokuman: the ϑ of
/// "çizgisel sürat (ϑ) denir" in a physics book) was a paragraph by itself and cut the paragraph
/// around it in three, which a typed letter then laid out one over the other.
///
/// The frame must stand between other kids of the outer paragraph: one anchored before its
/// first word or after its last is a label hung beside it (the "A", "B" before the paragraphs of
/// a reading text) and stays a paragraph of its own. Only grouping elements are looked through
/// on the way out ([`GROUPING`]): a paragraph in a table cell, a list item, a note or a figure
/// that is itself anchored in a paragraph stays its own, and so does one under a type this
/// does not know.
fn paragraph_of(doc: &Document, element: &Object, roles: &Dict, read: &mut HashSet<u32>) -> Option<usize> {
    let mut at = element.clone();
    let mut found = None;
    // The element the walk came up from.
    let mut below = None;
    for _ in 0..MAX_DEPTH {
        let Object::Ref(r) = at else { break };
        let held = follow(doc, &at, read);
        let Some(dict) = held.as_dict() else { break };
        if dict.get(b"Type").and_then(Object::as_name) == Some(b"StructTreeRoot".as_slice()) {
            break;
        }
        let Some(kind) = dict.get(b"S").and_then(Object::as_name).map(|s| role(s, roles)) else { break };
        let scope = usize::try_from(r.num).ok().map(|n| STRUCTURE + n);
        if found.is_none() {
            if PARAGRAPHS.contains(&kind.as_slice()) {
                found = scope;
                // Only text set as a paragraph of its own can be a frame in another's line.
                if !HOSTS.contains(&kind.as_slice()) {
                    break;
                }
            }
        } else if HOSTS.contains(&kind.as_slice()) {
            if !below.is_some_and(|below| between_kids(doc, dict, below, read)) {
                break;
            }
            found = scope;
        } else if !GROUPING.contains(&kind.as_slice()) {
            break;
        }
        let Some(parent) = dict.get(b"P") else { break };
        below = Some(r.num);
        at = parent.clone();
    }
    found
}

/// Whether the element numbered `kid` stands among the kids of `element` with a kid before it
/// and a kid after it.
fn between_kids(doc: &Document, element: &Dict, kid: u32, read: &mut HashSet<u32>) -> bool {
    let Some(kids) = element.get(b"K") else { return false };
    // The array itself may be given by reference; a kid that is one is told by its number.
    let kids = match kids {
        Object::Ref(r) if r.num == kid => return false,
        other => follow(doc, other, read),
    };
    let Some(kids) = kids.as_array() else { return false };
    let at = kids.iter().position(|k| matches!(k, Object::Ref(r) if r.num == kid));
    at.is_some_and(|at| at > 0 && at + 1 < kids.len())
}

/// A structure type as the role map makes it a standard one.
fn role(kind: &[u8], roles: &Dict) -> Vec<u8> {
    let mut kind = kind.to_vec();
    for _ in 0..8 {
        if PARAGRAPHS.contains(&kind.as_slice()) {
            break;
        }
        match roles.get(&kind).and_then(Object::as_name) {
            Some(mapped) if mapped != kind.as_slice() => kind = mapped.to_vec(),
            _ => break,
        }
    }
    kind
}

/// The lowest and highest key under the number tree node `node`, from its `/Limits`.
fn limits(doc: &Document, node: &Object, read: &mut HashSet<u32>) -> Option<(i64, i64)> {
    let held = follow(doc, node, read);
    let limits = follow(doc, held.as_dict()?.get(b"Limits")?, read);
    let limits = limits.as_array()?;
    Some((limits.first().and_then(Object::as_int)?, limits.get(1).and_then(Object::as_int)?))
}

/// The value for `key` in the number tree `node` (§7.9.7).
fn number_tree_get(doc: &Document, node: &Object, key: i64, depth: usize, read: &mut HashSet<u32>) -> Option<Object> {
    if depth > MAX_DEPTH {
        return None;
    }
    let held = follow(doc, node, read);
    let dict = held.as_dict()?;
    if let Some(limits) = dict.get(b"Limits").map(|o| follow(doc, o, read))
        && let Some(limits) = limits.as_array()
    {
        let low = limits.first().and_then(Object::as_int)?;
        let high = limits.get(1).and_then(Object::as_int)?;
        if key < low || key > high {
            return None;
        }
    }
    if let Some(nums) = dict.get(b"Nums").map(|o| follow(doc, o, read))
        && let Some(nums) = nums.as_array()
    {
        for pair in nums.chunks(2) {
            if let [k, v] = pair
                && k.as_int() == Some(key)
            {
                return Some(v.clone());
            }
        }
    }
    let kids = follow(doc, dict.get(b"Kids")?, read);
    let kids = kids.as_array()?;
    // The kids stand in the order of their keys, each with the limits of what is under it: the
    // one that holds `key` is found by halving, so the kids before it, each as large as a whole
    // leaf of the tree, are not all fetched on the way.
    let (mut low, mut high) = (0, kids.len());
    let mut tried = None;
    while low < high {
        let middle = low + (high - low) / 2;
        let Some(kid) = kids.get(middle) else { break };
        match limits(doc, kid, read) {
            Some((first, _)) if key < first => high = middle,
            Some((_, last)) if key > last => low = middle + 1,
            Some(_) => {
                if let Some(value) = number_tree_get(doc, kid, key, depth + 1, read) {
                    return Some(value);
                }
                tried = Some(middle);
                break;
            }
            None => break,
        }
    }
    // Not found that way: a tree out of order, or with a kid that has no limits, is searched
    // whole, as a reader that trusts no order does.
    kids.iter().enumerate().filter(|(i, _)| Some(*i) != tried).find_map(|(_, kid)| number_tree_get(doc, kid, key, depth + 1, read))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-page tagged document. Object 3 is the page (`/StructParents` `key`), 4 the structure
    /// tree root, 5 the parent tree's root with `kids` (the objects from 10 on, in the order
    /// given) and `more` the objects from 30 on (structure elements).
    fn tagged(key: i64, kids: &[&str], more: &[&str]) -> Document {
        let kid_refs: Vec<String> = (0..kids.len()).map(|i| format!("{} 0 R", 10 + i)).collect();
        let mut objs: Vec<(usize, String)> = vec![
            (1, "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 4 0 R >>".into()),
            (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into()),
            (3, format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /StructParents {key} >>")),
            (4, "<< /Type /StructTreeRoot /K [30 0 R] /ParentTree 5 0 R >>".into()),
            (5, format!("<< /Kids [{}] >>", kid_refs.join(" "))),
        ];
        objs.extend(kids.iter().enumerate().map(|(i, k)| (10 + i, k.to_string())));
        objs.extend(more.iter().enumerate().map(|(i, m)| (30 + i, m.to_string())));
        let size = objs.iter().map(|(n, _)| n + 1).max().unwrap_or(1);
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = vec![None; size];
        for (n, o) in &objs {
            offsets[*n] = Some(out.len());
            out.extend_from_slice(format!("{n} 0 obj\n{o}\nendobj\n").as_bytes());
        }
        let x = out.len();
        out.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
        for o in offsets.iter().skip(1) {
            match o {
                Some(o) => out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes()),
                None => out.extend_from_slice(b"0000000000 65535 f \n"),
            }
        }
        out.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n").as_bytes());
        Document::open(Arc::new(out)).unwrap()
    }

    /// Eight leaves of two pages each, every page's array written inside its leaf, as InDesign
    /// writes a large book's. Page 13's identifiers 0 and 1 are of the paragraph 30, identifier 2
    /// of the span 31 inside the paragraph 32.
    fn leaves() -> Vec<String> {
        (0..8)
            .map(|i| {
                let (a, b) = (2 * i, 2 * i + 1);
                let list = |key: i64| if key == 13 { "[30 0 R 30 0 R 31 0 R]" } else { "[33 0 R]" };
                format!("<< /Limits [{a} {b}] /Nums [{a} {} {b} {}] >>", list(a), list(b))
            })
            .collect()
    }

    const ELEMENTS: [&str; 4] = [
        "<< /Type /StructElem /S /P /P 4 0 R >>",
        "<< /Type /StructElem /S /Span /P 32 0 R >>",
        "<< /Type /StructElem /S /H1 /P 4 0 R >>",
        "<< /Type /StructElem /S /Figure /P 4 0 R >>",
    ];

    fn page(doc: &Document) -> Dict {
        pdfcraft_model::page(doc, 0).unwrap().dict
    }

    #[test]
    fn a_page_list_written_inside_a_leaf_gives_the_pages_paragraphs() {
        let leaves = leaves();
        let doc = tagged(13, &leaves.iter().map(String::as_str).collect::<Vec<_>>(), &ELEMENTS);
        let scopes = read_scopes(&doc, 13, &mut HashSet::new());
        assert_eq!(scopes, HashMap::from([(0, STRUCTURE + 30), (1, STRUCTURE + 30), (2, STRUCTURE + 32)]));
        // A page of figures alone has no paragraph, and a page the tree does not list has none.
        assert!(read_scopes(&doc, 4, &mut HashSet::new()).is_empty());
        assert!(read_scopes(&doc, 99, &mut HashSet::new()).is_empty());
    }

    /// Each leaf of a large book's parent tree holds the arrays of 32 pages, megabytes of them:
    /// going through every leaf before the page's own made a reading at page 400 take three
    /// times one at page 105.
    #[test]
    fn the_leaves_before_the_pages_own_are_not_all_fetched() {
        let leaves = leaves();
        let doc = tagged(13, &leaves.iter().map(String::as_str).collect::<Vec<_>>(), &ELEMENTS);
        let mut read = HashSet::new();
        assert_eq!(read_scopes(&doc, 13, &mut read).len(), 3);
        let fetched: Vec<u32> = (10..18).filter(|n| read.contains(n)).collect();
        assert!(fetched.contains(&16), "the page's own leaf is read: {fetched:?}");
        assert!(fetched.len() <= 3, "the leaf is found by halving, not by reading the six before it: {fetched:?}");
    }

    #[test]
    fn a_tree_whose_kids_are_out_of_order_is_searched_whole() {
        let leaves = leaves();
        // The page's leaf first, where halving by the limits of the others never looks.
        let kids = [&leaves[6], &leaves[0], &leaves[1], &leaves[2]].map(String::as_str);
        let doc = tagged(13, &kids, &ELEMENTS);
        assert_eq!(read_scopes(&doc, 13, &mut HashSet::new()).len(), 3);
        // A kid without limits, between kids that have them.
        let bare = "<< /Nums [13 [32 0 R]] >>";
        let kids = [leaves[0].as_str(), bare, leaves[1].as_str()];
        let doc = tagged(13, &kids, &ELEMENTS);
        assert_eq!(read_scopes(&doc, 13, &mut HashSet::new()), HashMap::from([(0, STRUCTURE + 32)]));
    }

    /// A typed letter reads its page's lines several times, after every change it makes to the
    /// page: the structure tree, which those changes leave alone, is gone through once.
    #[test]
    fn scopes_are_read_once_and_again_only_when_the_tree_was_edited() {
        let leaves = leaves();
        let mut doc = tagged(13, &leaves.iter().map(String::as_str).collect::<Vec<_>>(), &ELEMENTS);
        let kept = Mutex::new(Kept::default());
        let first = scopes_kept_in(&kept, &doc, &page(&doc));
        assert_eq!(first.len(), 3);
        assert!(Arc::ptr_eq(&first, &scopes_kept_in(&kept, &doc, &page(&doc))), "a second reading is the first one's");
        // An edit elsewhere (a new object, the page itself) leaves them as they are.
        doc.add(Object::Null);
        doc.update_dict(ObjRef::new(3, 0), |d| d.set(b"Rotate".to_vec(), Object::Int(90))).unwrap();
        assert!(Arc::ptr_eq(&first, &scopes_kept_in(&kept, &doc, &page(&doc))));
        // The paragraph becomes a span of nothing: its identifiers are no paragraph's any more.
        doc.update_dict(ObjRef::new(30, 0), |d| d.set(b"S".to_vec(), Object::name("Span"))).unwrap();
        let edited = scopes_kept_in(&kept, &doc, &page(&doc));
        assert_eq!(*edited, HashMap::from([(2, STRUCTURE + 32)]), "an edited element is read again");
        // What was read from an edited object is not kept: its next edit shows at once.
        doc.update_dict(ObjRef::new(30, 0), |d| d.set(b"S".to_vec(), Object::name("H2"))).unwrap();
        assert_eq!(scopes_kept_in(&kept, &doc, &page(&doc)).len(), 3);
        // Another page of the same document has scopes of its own.
        doc.update_dict(ObjRef::new(3, 0), |d| d.set(b"StructParents".to_vec(), Object::Int(4))).unwrap();
        assert!(scopes_kept_in(&kept, &doc, &page(&doc)).is_empty());
    }

    /// A page whose identifiers 0 and 2 are of the paragraph 30 and 1 of the paragraph 32, which is
    /// inside the element 31 of type `wrapper`, a kid of 30 where `kids` (30's `/K`) puts it.
    fn framed(kids: &str, wrapper: &str) -> HashMap<i64, usize> {
        let elements = [
            format!("<< /Type /StructElem /S /P /P 4 0 R /K {kids} >>"),
            format!("<< /Type /StructElem /S /{wrapper} /P 30 0 R /K 32 0 R >>"),
            "<< /Type /StructElem /S /P /P 31 0 R /K 1 >>".to_owned(),
            "[0 31 0 R 2]".to_owned(),
        ];
        let doc = tagged(13, &["<< /Nums [13 [30 0 R 32 0 R 30 0 R]] >>"], &elements.iter().map(String::as_str).collect::<Vec<_>>());
        read_scopes(&doc, 13, &mut HashSet::new())
    }

    /// InDesign tags a text frame anchored in a line as a paragraph of its own inside a section
    /// among the kids of the line's paragraph (Dokuman: the symbol ϑ in "çizgisel sürat (ϑ) denir"
    /// of a physics book, which cut its paragraph in three): between other kids of that
    /// paragraph it is part of it.
    #[test]
    fn a_paragraph_set_between_the_parts_of_another_is_part_of_it() {
        let (outer, inner) = (STRUCTURE + 30, STRUCTURE + 32);
        let whole = HashMap::from([(0, outer), (1, outer), (2, outer)]);
        let apart = HashMap::from([(0, outer), (1, inner), (2, outer)]);
        assert_eq!(framed("[0 31 0 R 2]", "Sect"), whole);
        assert_eq!(framed("[0 31 0 R 2]", "Div"), whole);
        // The kids given by reference.
        assert_eq!(framed("33 0 R", "Sect"), whole);
        // Anchored before the first word or after the last, it is a label hung beside the
        // paragraph (the "A", "B" before the paragraphs of a reading text), and the only kid is
        // no part of a line either.
        assert_eq!(framed("[31 0 R 0 2]", "Sect"), apart);
        assert_eq!(framed("[0 2 31 0 R]", "Sect"), apart);
        assert_eq!(framed("31 0 R", "Sect"), apart);
        // Inside something that is more than a grouping (a note, a figure, a table cell), or a
        // type this does not know, it stays a paragraph of its own.
        for wrapper in ["Note", "Figure", "TD", "Story"] {
            assert_eq!(framed("[0 31 0 R 2]", wrapper), apart, "{wrapper}");
        }
    }

    #[test]
    fn two_documents_never_share_scopes() {
        let leaves = leaves();
        let kids: Vec<&str> = leaves.iter().map(String::as_str).collect();
        let one = tagged(13, &kids, &ELEMENTS);
        let mut other = ELEMENTS;
        other[0] = "<< /Type /StructElem /S /Figure /P 4 0 R >>";
        let two = tagged(13, &kids, &other);
        let kept = Mutex::new(Kept::default());
        assert_eq!(scopes_kept_in(&kept, &one, &page(&one)).len(), 3);
        assert_eq!(*scopes_kept_in(&kept, &two, &page(&two)), HashMap::from([(2, STRUCTURE + 32)]));
        assert_eq!(scopes_kept_in(&kept, &one, &page(&one)).len(), 3);
    }
}
