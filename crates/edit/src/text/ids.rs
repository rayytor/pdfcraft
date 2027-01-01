//! Paragraph numbers (Dokuman): a page's paragraphs are guessed from where its rows stand, again
//! on every read, so an edit that moves rows could make the guess come out otherwise: a
//! paragraph joined its neighbour, or fell in two, and was no longer found. A page that is
//! edited with [`BlockStyle::ids`](super::BlockStyle::ids) has each run of each paragraph's rows opened
//! by an empty marker, `/PCPara <</ID n>> BDC EMC`, before the first text the run shows. From
//! then on the rows with one number are one paragraph and rows with different numbers are not
//! ([`group_layout`](crate::text_regions)), and only text without a number is guessed. The
//! markers draw nothing and are saved with the page.
//!
//! A number is the page object's number and a count within the page, so text that moves on to
//! another page keeps a number no paragraph there has.

use std::collections::{BTreeMap, HashMap, HashSet};

use pdfcraft_content::Op;
use pdfcraft_cos::{Dict, Document, Object};

use super::{EditError, content_streams, joined, page_dict, rewritten_contents, splice, text_lines};

/// The marker's name.
const LABEL: &[u8] = b"PCPara";

/// The count within a page takes this many bits of a number.
const COUNT_BITS: u32 = 20;

/// Set in the number of a run that carries none yet and is taken for its paragraph's
/// ([`label_page`]'s `adopt`): such a run joins no paragraph of another number, and whether it
/// goes on with its own or opens a new one (a line end was typed) is guessed as before. Never
/// written to a page.
pub(crate) const ADOPTED: u64 = 1 << 62;

/// The number `op` gives, when it opens a `/PCPara` marker.
pub(crate) fn label_id(op: &Op) -> Option<u64> {
    if op.name(0) != Some(LABEL) {
        return None;
    }
    let id = op.operands.get(1).and_then(Object::as_dict).and_then(|d| d.get(b"ID")).and_then(Object::as_int)?;
    u64::try_from(id).ok()
}

fn is_label(ops: &[Op], at: usize) -> bool {
    ops.get(at).is_some_and(|o| o.is("BDC") && o.name(0) == Some(LABEL)) && ops.get(at.saturating_add(1)).is_some_and(|o| o.is("EMC"))
}

fn label(id: u64) -> [Op; 2] {
    let mut properties = Dict::new();
    properties.set(b"ID".to_vec(), Object::Int(i64::try_from(id).unwrap_or(i64::MAX)));
    [Op::new("BDC", vec![Object::name("PCPara"), Object::Dict(properties)]), Op::new("EMC", vec![])]
}

/// Gives every paragraph of `page` a number of its own and writes it before each run of its rows: a
/// paragraph that has one keeps it, one without gets a new one, and of two that carry the same
/// one (a paragraph a line end parted) the second gets a new one. Markers no row follows any more
/// are taken out. Writes nothing when every row already says what it should.
///
/// `adopt` is the number of the paragraph an edit has just rewritten, on a page where every run
/// had a number before it: the runs without one are then the ones the edit wrote, and are rows of
/// that paragraph (or of one a line end parted from it), whichever other paragraph they stand
/// closest to. Guessed, a short last row joined the paragraph under it.
///
/// A run whose first text is shown by an operator that also shows text of another paragraph (one
/// `TJ` across two columns) gets no marker, and stays guessed.
pub(crate) fn label_page(doc: &mut Document, page: usize, adopt: Option<u64>) -> Result<(), EditError> {
    let mut lines = text_lines(doc, page)?;
    let blocks = match adopt {
        Some(id) => {
            lines.iter_mut().filter(|l| l.para.is_none()).for_each(|l| l.para = Some(id | ADOPTED));
            super::group_blocks_around(&lines, &|| super::push::drawn_boxes(doc, page))
        }
        None => super::page_blocks(doc, page, &lines),
    };
    let p = page_dict(doc, page)?;
    let streams = content_streams(doc, &p.dict)?;
    let pieces = joined(&streams);
    let ops = pieces.parse().ops;
    let shows = |i: &usize| ops.get(*i).is_some_and(|o| matches!(o.op.as_slice(), b"Tj" | b"TJ" | b"'" | b"\""));

    // The operators that show text of more than one paragraph.
    let mut owner: HashMap<usize, usize> = HashMap::new();
    let mut shared: HashSet<usize> = HashSet::new();
    for (b, block) in blocks.iter().enumerate() {
        for op in block.lines.iter().filter_map(|i| lines.get(*i)).flat_map(|l| l.ops.iter().copied()) {
            if owner.insert(op, b).is_some_and(|other| other != b) {
                shared.insert(op);
            }
        }
    }

    let base = u64::from(p.obj.num) << COUNT_BITS;
    let mask = (1u64 << COUNT_BITS) - 1;
    let mut next = lines.iter().filter_map(|l| l.para).filter(|id| id & !mask == base).map(|id| id & mask).max().map_or(0, |n| n.saturating_add(1));
    let mut taken: HashSet<u64> = HashSet::new();
    // For the first text-showing operator of each run of a row: its paragraph's number.
    let mut want: BTreeMap<usize, u64> = BTreeMap::new();
    for block in &blocks {
        let id = match block.id.map(|id| id & !ADOPTED) {
            Some(id) if taken.insert(id) => id,
            _ => {
                let id = base | (next & mask);
                next = next.saturating_add(1);
                taken.insert(id);
                id
            }
        };
        for line in block.lines.iter().filter_map(|i| lines.get(*i)) {
            if let Some(first) = line.ops.iter().copied().filter(shows).min().filter(|op| !shared.contains(op)) {
                want.insert(first, id);
            }
        }
    }

    let old: HashSet<usize> = (0..ops.len()).filter(|i| is_label(&ops, *i)).flat_map(|i| [i, i.saturating_add(1)]).collect();
    let says = |(at, id): (&usize, &u64)| at.checked_sub(2).is_some_and(|m| is_label(&ops, m) && ops.get(m).and_then(label_id) == Some(*id));
    if old.len() == want.len().saturating_mul(2) && want.iter().all(says) {
        return Ok(());
    }
    let new_data = splice(&pieces, &ops, |i| (want.get(&i).map(|id| label(*id).to_vec()).unwrap_or_default(), !old.contains(&i)));
    let contents = rewritten_contents(doc, &streams, new_data)?;
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(())
}

/// Whether every run of text on `page` carries a paragraph's number.
pub(crate) fn all_numbered(doc: &Document, page: usize) -> bool {
    text_lines(doc, page).is_ok_and(|lines| lines.iter().all(|l| l.para.is_some()))
}

/// The paragraph of `blocks` numbered `id`, when exactly one is.
pub(crate) fn find(blocks: &[super::TextBlock], id: Option<u64>) -> Option<usize> {
    let id = id?;
    let mut found = blocks.iter().enumerate().filter(|(_, b)| b.id == Some(id)).map(|(i, _)| i);
    let first = found.next()?;
    found.next().is_none().then_some(first)
}
