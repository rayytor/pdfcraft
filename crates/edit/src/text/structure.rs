//! Which tagged paragraph each marked-content sequence of a page is part of, from the document's
//! structure tree (ISO 32000-2 §14.7.5): a page's `/StructParents` names its entry in the
//! `/ParentTree`, an array of the structure elements its marked-content identifiers (`/MCID`)
//! belong to.
//!
//! The tag on the content itself is not enough. InDesign marks every word of a paragraph `/P` in
//! the content stream, each with its own `/MCID`, while the structure tree makes each of them a
//! `/Span` of one `/P` element (Dokuman: a maths book whose paragraphs read as one word each).

use std::collections::HashMap;

use pdfcraft_cos::{Dict, Document, Object};

/// Structure types that are a paragraph of their own, as [`super::interp`] reads content tags.
const PARAGRAPHS: [&[u8]; 11] = [b"P", b"H", b"H1", b"H2", b"H3", b"H4", b"H5", b"H6", b"LI", b"TD", b"TH"];
/// How deep a number tree or a structure element's parents are followed.
const MAX_DEPTH: usize = 32;
/// The most marked-content identifiers one page's array is read for.
const MAX_MCIDS: usize = 200_000;
/// Scope numbers from the structure tree are kept apart from the operator indexes other scopes
/// use.
const STRUCTURE: usize = 1 << 40;

/// For each `/MCID` of the page whose structure element is, or is inside, a paragraph element:
/// a scope number naming that paragraph element. Empty for an untagged page.
pub(super) fn paragraph_scopes(doc: &Document, page: &Dict) -> HashMap<i64, usize> {
    let mut scopes = HashMap::new();
    let Some(key) = page.get(b"StructParents").and_then(|o| doc.resolve(o).as_int()) else { return scopes };
    let Some(root) = doc.trailer().get(b"Root").and_then(|o| doc.dict(o)) else { return scopes };
    let Some(tree) = root.get(b"StructTreeRoot").and_then(|o| doc.dict(o)) else { return scopes };
    let roles = tree.get(b"RoleMap").and_then(|o| doc.dict(o)).unwrap_or_default();
    let Some(parents) = tree.get(b"ParentTree").and_then(|o| number_tree_get(doc, o, key, 0)) else { return scopes };
    let Some(elements) = doc.resolve(&parents).as_array().cloned() else { return scopes };
    let mut found: HashMap<u32, Option<usize>> = HashMap::new();
    for (mcid, element) in elements.iter().enumerate().take(MAX_MCIDS) {
        let Object::Ref(r) = element else { continue };
        let scope = *found.entry(r.num).or_insert_with(|| paragraph_of(doc, element, &roles));
        if let (Some(scope), Ok(mcid)) = (scope, i64::try_from(mcid)) {
            scopes.insert(mcid, scope);
        }
    }
    scopes
}

/// The paragraph element `element` is or is inside, as a scope number.
fn paragraph_of(doc: &Document, element: &Object, roles: &Dict) -> Option<usize> {
    let mut at = element.clone();
    for _ in 0..MAX_DEPTH {
        let Object::Ref(r) = at else { return None };
        let dict = doc.dict(&at)?;
        if dict.get(b"Type").and_then(Object::as_name) == Some(b"StructTreeRoot".as_slice()) {
            return None;
        }
        let kind = dict.get(b"S").and_then(Object::as_name).map(|s| role(s, roles))?;
        if PARAGRAPHS.contains(&kind.as_slice()) {
            return usize::try_from(r.num).ok().map(|n| STRUCTURE + n);
        }
        at = dict.get(b"P")?.clone();
    }
    None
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

/// The value for `key` in the number tree `node` (§7.9.7).
fn number_tree_get(doc: &Document, node: &Object, key: i64, depth: usize) -> Option<Object> {
    if depth > MAX_DEPTH {
        return None;
    }
    let dict = doc.dict(node)?;
    if let Some(limits) = dict.get(b"Limits").map(|o| doc.resolve(o)).and_then(|o| o.as_array().cloned()) {
        let low = limits.first().and_then(Object::as_int)?;
        let high = limits.get(1).and_then(Object::as_int)?;
        if key < low || key > high {
            return None;
        }
    }
    if let Some(nums) = dict.get(b"Nums").map(|o| doc.resolve(o)).and_then(|o| o.as_array().cloned()) {
        for pair in nums.chunks(2) {
            if let [k, v] = pair
                && k.as_int() == Some(key)
            {
                return Some(v.clone());
            }
        }
    }
    let kids = dict.get(b"Kids").map(|o| doc.resolve(o)).and_then(|o| o.as_array().cloned())?;
    kids.iter().find_map(|kid| number_tree_get(doc, kid, key, depth + 1))
}
