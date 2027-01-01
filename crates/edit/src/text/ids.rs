//! Paragraph numbers (Dokuman): a page's paragraphs are guessed from where its rows stand, again
//! on every read, so an edit that moves rows could make the guess come out otherwise: a
//! paragraph joined its neighbour, or fell in two, and was no longer found. A page that is
//! edited with [`BlockStyle::ids`](super::BlockStyle::ids) has each run of each paragraph's rows opened
//! by an empty marker, `/PCPara <</ID n>> BDC EMC`, before the first text the run shows. From
//! then on the rows with one number are one paragraph and rows with different numbers are not
//! ([`group_layout`](crate::text_regions)), and only text without a number is guessed. The
//! markers draw nothing and are saved with the page.
//!
//! The first marker of a paragraph says its settings too ([`super::settings`]).
//!
//! A number is the page object's number and a count within the page, so text that moves on to
//! another page keeps a number no paragraph there has.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use pdfcraft_content::Op;
use pdfcraft_cos::{Dict, Document, Object};

use super::settings::{self, Edited};
use super::{EditError, ParagraphSettings, content_streams, joined, page_dict, rewritten_contents, splice, text_lines};

/// The marker's name.
const LABEL: &[u8] = b"PCPara";

/// The count within a page takes this many bits of a number.
const COUNT_BITS: u32 = 20;

/// Set in a count that also says where its paragraph is read on the page: the lower count comes first
/// ([`read_before`]). The ones without it (pages numbered before this was there, or one where no
/// count is free between two) say nothing of the order.
const ORDERED: u64 = 1 << (COUNT_BITS - 1);

/// Most counts left free between two paragraphs when a page gets its numbers, for those typed
/// between them later.
const SPREAD: u64 = 4096;

/// Set in the number of a run that carries none yet and is taken for its paragraph's
/// ([`label_page`]'s `adopt`): such a run joins no paragraph of another number, and whether it
/// goes on with its own or opens a new one (a line end was typed) is guessed as before. Never
/// written to a page.
pub(crate) const ADOPTED: u64 = 1 << 62;

/// What a `/PCPara` marker says of its paragraph: its number, and its settings where it has them.
#[derive(Clone, Copy)]
pub(crate) struct Label {
    pub id: u64,
    pub settings: Option<ParagraphSettings>,
}

/// What `op` says, when it opens a `/PCPara` marker.
pub(crate) fn read(op: &Op) -> Option<Label> {
    label_id(op).map(|id| Label { id, settings: settings::read(op) })
}

/// The number a `/PCPara` marker `op` gives, and whether it says settings too.
pub(crate) fn paragraph_mark(op: &Op) -> Option<(u64, bool)> {
    read(op).map(|label| (label.id, label.settings.is_some()))
}

/// The number `op` gives, when it opens a `/PCPara` marker.
fn label_id(op: &Op) -> Option<u64> {
    if op.name(0) != Some(LABEL) {
        return None;
    }
    let id = op.operands.get(1).and_then(Object::as_dict).and_then(|d| d.get(b"ID")).and_then(Object::as_int)?;
    u64::try_from(id).ok()
}

/// Whether the paragraph numbered `a` comes before the one numbered `b` in the order their page is
/// read in, where the numbers say it.
pub(crate) fn read_before(a: u64, b: u64) -> Option<bool> {
    let (a, b) = (a & !ADOPTED, b & !ADOPTED);
    (a >> COUNT_BITS == b >> COUNT_BITS && a & b & ORDERED != 0 && a != b).then_some(a < b)
}

/// The counts of `blocks`' new numbers, by block: between those of the paragraphs listed around
/// each, all over the range on a page that has none. None for a block that has a number, or where
/// no count is free.
fn places(ids: &[Option<u64>], base: u64) -> Vec<Option<u64>> {
    let mask = ORDERED - 1;
    let count = |id: &Option<u64>| id.filter(|id| id & !(mask | ORDERED) == base && id & ORDERED != 0).map(|id| id & mask);
    let mut out = vec![None; ids.len()];
    let mut at = 0;
    while at < ids.len() {
        if ids.get(at).is_some_and(Option::is_some) {
            at += 1;
            continue;
        }
        // Every new one up to the next that has a number.
        let run = ids.iter().skip(at).take_while(|id| id.is_none()).count();
        let low = ids.iter().take(at).filter_map(count).next_back().unwrap_or(0);
        let high = ids.iter().skip(at + run).find_map(count);
        // Among others most of the room stays behind them: paragraphs are typed one after the other.
        let room = high.unwrap_or(mask).saturating_sub(low);
        let parts = (run as u64).saturating_add(1);
        let step = if high.is_some() { (room / 16).min(room / parts).max(1) } else { (room / parts).min(SPREAD) };
        for (k, slot) in out.iter_mut().skip(at).take(run).enumerate() {
            let place = low.saturating_add(step.saturating_mul(k as u64 + 1));
            *slot = (step > 0 && place > low && place < high.unwrap_or(mask)).then_some(place | ORDERED);
        }
        at += run;
    }
    out
}

fn is_label(ops: &[Op], at: usize) -> bool {
    ops.get(at).is_some_and(|o| o.is("BDC") && o.name(0) == Some(LABEL)) && ops.get(at.saturating_add(1)).is_some_and(|o| o.is("EMC"))
}

fn label(id: u64, settings: Option<&ParagraphSettings>) -> [Op; 2] {
    let mut properties = Dict::new();
    properties.set(b"ID".to_vec(), Object::Int(i64::try_from(id).unwrap_or(i64::MAX)));
    if let Some((key, values)) = settings.map(settings::write) {
        properties.set(key, values);
    }
    [Op::new("BDC", vec![Object::name("PCPara"), Object::Dict(properties)]), Op::new("EMC", vec![])]
}

/// Gives every paragraph of `page` a number of its own and writes it before each run of its rows: a
/// paragraph that has one keeps it, one without gets a new one, and of two that carry the same
/// one (a paragraph a line end parted) the second gets a new one. Markers no row follows any more
/// are taken out. The first marker of each says its settings too ([`settings`](super::settings)):
/// those it has, or without any those read off its rows now. Writes nothing when every row already
/// says what it should.
///
/// `adopt` is the paragraph an edit has just rewritten, and the runs of the page that had no
/// number before it: the others without one are then the ones the edit wrote, and are rows of
/// that paragraph (or of one a line end parted from it), whichever other paragraph they stand
/// closest to. Guessed, a short last row joined the paragraph under it.
///
/// A run whose first text is shown by an operator that also shows text of another paragraph (one
/// `TJ` across two columns) gets no marker, and stays guessed.
pub(crate) fn label_page(doc: &mut Document, page: usize, adopt: Option<&Edited<'_>>) -> Result<(), EditError> {
    let mut lines = text_lines(doc, page)?;
    let blocks = match adopt {
        Some(Edited { id, parted, unnumbered, .. }) => {
            // Without a line end in its text that makes paragraphs the edited one is still one: nothing is guessed.
            let lent = if *parted { id | ADOPTED } else { *id };
            lines
                .iter_mut()
                .filter(|l| l.para.is_none() && (unnumbered.is_empty() || !unnumbered.contains(&Run::of(l))))
                .for_each(|l| l.para = Some(lent));
            super::group_blocks_around(&lines, &|| super::push::drawn_boxes(doc, page))
        }
        None => super::page_blocks(doc, page, &lines),
    };
    let p = page_dict(doc, page)?;
    let streams = content_streams(doc, &p.dict)?;
    let pieces = joined(&streams);
    let ops = super::held::ops(&pieces);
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

    // For each text-showing operator, the one before it.
    let order: Vec<usize> = (0..ops.len()).filter(shows).collect();
    let before: HashMap<usize, usize> = order.iter().copied().zip(order.iter().copied().skip(1)).map(|(a, b)| (b, a)).collect();

    let base = u64::from(p.obj.num) << COUNT_BITS;
    let mask = (1u64 << COUNT_BITS) - 1;
    let plain = |id: &u64| id & !mask == base && id & ORDERED == 0;
    let mut next = lines.iter().filter_map(|l| l.para).filter(plain).map(|id| id & mask).max().map_or(0, |n| n.saturating_add(1));
    let mut taken: HashSet<u64> = HashSet::new();
    let mut kept: HashSet<u64> = HashSet::new();
    let has: Vec<Option<u64>> = blocks.iter().map(|b| b.id.map(|id| id & !ADOPTED).filter(|id| kept.insert(*id))).collect();
    let places = places(&has, base);
    // For the text-showing operators that start a run of a row: their paragraph's number.
    let mut want: BTreeMap<usize, (u64, Option<ParagraphSettings>)> = BTreeMap::new();
    let mut parts = 0;
    for (at, block) in blocks.iter().enumerate() {
        let edited = adopt.filter(|e| block.id.is_some_and(|id| id & !ADOPTED == e.id));
        let mut set = match edited {
            Some(edited) => {
                parts += 1;
                settings::after_edit(doc, page, &lines, &blocks, at, edited, parts - 1)
            }
            None => block.settings.or_else(|| settings::guess(doc, page, &lines, &blocks, at)),
        };
        let id = match block.id.map(|id| id & !ADOPTED) {
            Some(id) if taken.insert(id) => id,
            _ => {
                let id = match places.get(at).copied().flatten() {
                    Some(place) => base | place,
                    None => {
                        next = next.saturating_add(1);
                        base | ((next - 1) & (ORDERED - 1))
                    }
                };
                taken.insert(id);
                id
            }
        };
        for line in block.lines.iter().filter_map(|i| lines.get(*i)) {
            let own: BTreeSet<usize> = line.ops.iter().copied().filter(shows).collect();
            // The first operator of the run stands for all of it. A run with other text drawn among
            // its own (the links put in the gaps a line leaves for them) comes apart when it
            // moves: each operator of it says the number. So does one with a letter of another font in it
            // (an accented symbol, which is no text of the run): its rest stood without a number then.
            let fonts = |a: usize, b: usize| ops.get(a..b).unwrap_or_default().iter().any(|o| o.is("Tf"));
            let whole = own.iter().zip(own.iter().skip(1)).all(|(a, b)| before.get(b) == Some(a) && !fonts(*a, *b));
            for op in own.iter().copied().take(if whole { 1 } else { own.len() }).filter(|op| !shared.contains(op)) {
                // Two runs of one line may come from one operator.
                want.entry(op).or_insert_with(|| (id, set.take()));
            }
        }
    }

    let old: HashSet<usize> = (0..ops.len()).filter(|i| is_label(&ops, *i)).flat_map(|i| [i, i.saturating_add(1)]).collect();
    let says = |(at, (id, set)): (&usize, &(u64, Option<ParagraphSettings>))| {
        let marker = at.checked_sub(2).filter(|m| is_label(&ops, *m)).and_then(|m| ops.get(m));
        marker.and_then(read).is_some_and(|label| label.id == *id && settings::same(label.settings, *set))
    };
    if old.len() == want.len().saturating_mul(2) && want.iter().all(says) {
        return Ok(());
    }
    let new_data =
        splice(&pieces, &ops, |i| (want.get(&i).map(|(id, set)| label(*id, set.as_ref()).to_vec()).unwrap_or_default(), !old.contains(&i)));
    let contents = rewritten_contents(doc, &streams, new_data)?;
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(())
}

/// Whether any paragraph of `page` has a number.
pub(crate) fn any_numbered(doc: &Document, page: usize) -> bool {
    text_lines(doc, page).is_ok_and(|lines| lines.iter().any(|l| l.para.is_some()))
}

/// A run of text as it is found again after an edit moved it up or down the page: what it shows and where along
/// its line.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct Run {
    text: String,
    font: String,
    size: i64,
    left: i64,
    /// Whether it stands in a paragraph a rewrite marked.
    marked: bool,
}

impl Run {
    fn of(line: &super::TextLine) -> Run {
        let tenths = |v: f64| (v * 10.0).round() as i64;
        Run {
            text: line.text.clone(),
            font: line.base_font.clone(),
            size: tenths(line.size),
            left: tenths(line.rect[0]),
            marked: line.scope.is_some(),
        }
    }
}

/// The runs of `page` no number could be written for: their operator also shows text of another paragraph.
pub(crate) fn unnumbered(doc: &Document, page: usize) -> HashSet<Run> {
    text_lines(doc, page).map(|lines| lines.iter().filter(|l| l.para.is_none()).map(Run::of).collect()).unwrap_or_default()
}

/// The paragraph of `blocks` numbered `id`, when exactly one is.
pub(crate) fn find(blocks: &[super::TextBlock], id: Option<u64>) -> Option<usize> {
    let id = id?;
    let mut found = blocks.iter().enumerate().filter(|(_, b)| b.id == Some(id)).map(|(i, _)| i);
    let first = found.next()?;
    found.next().is_none().then_some(first)
}
