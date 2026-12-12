//! The stacking order of one object among everything its page draws.
//!
//! The object leaves its place and is drawn again elsewhere: an added item's own stream is moved
//! whole, and a paragraph or picture of the page becomes a stream of its own that draws it as it
//! was (the copy [`super::copy_objects`] makes, with its clips, colours and opacity). Between two
//! streams of a page the graphics state must be the initial one, so where the object goes between
//! two things of one `q … Q`, the page's content is closed there and opened again after it in the
//! same state.

use std::collections::{BTreeSet, HashMap};

use pdfcraft_content::{Matrix, Op, serialize_ops};
use pdfcraft_cos::{Dict, Document, Object, Stream};

use super::{ObjectKind, ObjectTarget, checked_streams, copy_objects, editable_objects};
use crate::images::ArrangeOrder;
use crate::place::{place_on_top, stream_tag};
use crate::text::{PagePaint, page_paint};
use crate::{EditError, MarkKind};

/// Marks the place in the rewritten content where the object's stream goes.
const CUT: &[u8] = b"/PdfCraftArrangeHere MP";

fn refused(why: &str) -> EditError {
    EditError::Invalid(why.into())
}

/// Change where object `target` (from [`editable_objects`] of `page`) is in the stacking order.
///
/// `BringToFront` draws it after everything else; `SendToBack` before everything else, but in
/// front of the page's background under it, which would hide it (a fill that covers the page, or
/// one in the background's own colour, as the white panels browsers print text on).
/// `BringForward` and `SendBackward` move it just past the nearest thing in that direction that it
/// overlaps (a paragraph, a picture, an added item or a drawn shape): things it does not touch
/// make no visible difference and are passed too. An order the object already has is refused.
pub fn arrange_object(doc: &mut Document, page: usize, target: ObjectTarget, order: ArrangeOrder) -> Result<(), EditError> {
    checked_streams(doc, page)?;
    let paint = page_paint(doc, page)?;
    let pieces = crate::text::joined(&paint.streams);
    let p = pdfcraft_model::page(doc, page).ok_or(EditError::NoSuchPage(page))?;
    let gone = || refused("the selected object no longer exists; select the objects again");
    if !editable_objects(doc, page)?.iter().any(|o| o.target == target) {
        return Err(gone());
    }
    let added = (target.kind == ObjectKind::Added).then(|| crate::added_on(doc, page).into_iter().nth(target.index).map(|a| a.obj)).flatten();
    let stream_of = |i: usize| paint.ops.get(i).map(|op| pieces.pieces_of(op).0);
    let own: BTreeSet<usize> = match target.kind {
        ObjectKind::Added => {
            let obj = added.ok_or_else(gone)?;
            let stream = paint.streams.iter().position(|s| s.entry.as_ref() == Some(obj)).ok_or_else(gone)?;
            (0..paint.ops.len()).filter(|i| stream_of(*i) == Some(stream)).collect()
        }
        ObjectKind::Text => crate::text::paragraph_ops(doc, page, &[target.index], false)?,
        ObjectKind::Image => crate::images::image_ops(doc, page, &[target.index])?.into_iter().collect(),
    };
    let (Some(&first), Some(&last)) = (own.first(), own.last()) else { return Err(gone()) };
    let boxes: Vec<[f64; 4]> = paint.painted.iter().filter(|e| own.contains(&e.op)).map(|e| e.rect).collect();
    let others = || paint.painted.iter().filter(|e| !own.contains(&e.op));
    let meets = |r: &[f64; 4]| boxes.iter().any(|b| pdfcraft_content::overlaps(*b, *r, 0.0));
    let cuts = cut_points(doc, &paint, &pieces)?;

    // The object stays in front of the background under it, which would hide it: the operators
    // before this one.
    let floor = others().filter(|e| e.ground && e.op < first && meets(&e.rect)).map(|e| e.op.saturating_add(1)).max().unwrap_or(0);

    // Where it goes: before this operator, or on top of everything.
    let at = match order {
        ArrangeOrder::BringToFront => {
            if !others().any(|e| e.op > first) {
                return Err(refused("the object is already in front"));
            }
            None
        }
        ArrangeOrder::SendToBack => {
            if !others().any(|e| !e.ground && (floor..last).contains(&e.op)) {
                return Err(refused("the object is already at the back"));
            }
            Some(cuts.iter().copied().find(|c| *c >= floor).unwrap_or(paint.ops.len()))
        }
        ArrangeOrder::BringForward => {
            let next = others().filter(|e| (e.shows || e.ground) && (e.op > last || (e.op > first && own.len() > 1))).find(|e| meets(&e.rect));
            let next = next.ok_or_else(|| refused("nothing the object overlaps is in front of it"))?;
            let end = whole_object(doc, page, next.op)?.1;
            Some(cuts.iter().copied().find(|c| *c > end).unwrap_or(paint.ops.len()))
        }
        ArrangeOrder::SendBackward => {
            let next = others().filter(|e| e.shows && e.op >= floor && (e.op < first || (e.op < last && own.len() > 1))).rfind(|e| meets(&e.rect));
            let next = next.ok_or_else(|| refused("nothing the object overlaps is behind it"))?;
            let start = whole_object(doc, page, next.op)?.0;
            Some(cuts.iter().copied().rev().find(|c| *c <= start.max(floor)).unwrap_or(0))
        }
    };

    let mut work = doc.clone();
    // What draws the object in its new place, and the page's content without it.
    let (object, moved_tag) = match added {
        Some(obj) => (Object::Ref(obj), None),
        None => {
            let tag = own_tag(&paint, &own);
            let mut data = Vec::new();
            if let Some((open, _)) = tag {
                data.extend(serialize_ops(paint.ops.get(open..=open).unwrap_or_default()));
            }
            // The copy sets the state it needs; what follows it must not see that.
            data.extend_from_slice(b"q\n");
            data.extend(copy_objects(doc, page, &[target])?.content);
            data.extend_from_slice(b"\nQ\n");
            if tag.is_some() {
                data.extend_from_slice(b"EMC\n");
            }
            (Object::Ref(work.add(Object::Stream(Stream::flate(Dict::new(), &data)))), tag)
        }
    };
    let shows: std::collections::HashSet<usize> = match target.kind {
        ObjectKind::Text => own.iter().copied().collect(),
        _ => Default::default(),
    };
    let resources = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let mut advances = crate::text::dropped_advances(doc, &paint.ops, &resources, &shows);
    let (mut leave, mut enter, mut base_dirty) = (Vec::new(), Vec::new(), false);
    if let Some(at) = at {
        let levels = state_at(&paint.ops, at)?;
        base_dirty = levels.first().is_some_and(|l| !l.is_empty());
        let depth = if base_dirty { levels.len() } else { levels.len().saturating_sub(1) };
        leave = vec![Op::new("Q", Vec::new()); depth];
        for level in levels.iter().skip(usize::from(!base_dirty)) {
            enter.push(Op::new("q", Vec::new()));
            enter.extend(level.iter().cloned());
        }
    }
    let here = |leave: &[Op], enter: &[Op]| {
        let mut out = leave.to_vec();
        out.push(Op::new("MP", vec![Object::name("PdfCraftArrangeHere")]));
        out.extend_from_slice(enter);
        out
    };
    let mut data = crate::text::splice(&pieces, &paint.ops, |i| {
        let mut out = if at == Some(i) { here(&leave, &enter) } else { Vec::new() };
        let is_tag = moved_tag.is_some_and(|(open, close)| i == open || i == close);
        if added.is_some() || !(own.contains(&i) || is_tag) {
            return (out, true);
        }
        if shows.contains(&i) {
            out.extend(paint.ops.get(i).map(crate::text::show_side_effects).unwrap_or_default());
            out.extend(advances.remove(&i));
        }
        (out, false)
    });
    if at.is_some_and(|at| at >= paint.ops.len())
        && let Some(end) = data.last_mut()
    {
        end.push(b'\n');
        end.extend(serialize_ops(&here(&leave, &enter)));
    }
    let cut = data.iter().enumerate().find_map(|(s, d)| d.windows(CUT.len()).position(|w| w == CUT).map(|b| (s, b)));
    let (before, after) = match cut {
        Some((s, b)) => {
            let d = data.get_mut(s).ok_or_else(gone)?;
            let after = d.split_off(b).split_off(CUT.len());
            (Some(s), after)
        }
        None => (None, Vec::new()),
    };
    let mut list = match crate::text::rewritten_contents(&mut work, &paint.streams, data)? {
        Object::Array(a) => a,
        one => vec![one],
    };
    if let Some(s) = before {
        // The second half of the stream that was cut keeps the first half's dictionary (its tag).
        let mut tag = Dict::new();
        if let Some(t) = list.get(s).and_then(|o| stream_tag(&work, o)).filter(|t| t != "Wrap") {
            tag.set(b"PCMark".to_vec(), Object::name(&t));
        }
        let blank = |d: &[u8]| d.iter().all(u8::is_ascii_whitespace);
        if !blank(&after) {
            list.insert(s.saturating_add(1), Object::Ref(work.add(Object::Stream(Stream::flate(tag, &after)))));
        }
        if base_dirty {
            // The page sets state outside any `q`: keep it from the object.
            list.insert(0, Object::Ref(work.add(Object::Stream(Stream::from_raw(Dict::new(), b"q\n".to_vec())))));
            list.push(Object::Ref(work.add(Object::Stream(Stream::from_raw(Dict::new(), b"\nQ\n".to_vec())))));
        }
        let place = s.saturating_add(1).saturating_add(usize::from(base_dirty));
        if added.is_some() {
            let old = list.iter().position(|o| *o == object).ok_or_else(gone)?;
            list.insert(place, object.clone());
            list.remove(if old >= place { old.saturating_add(1) } else { old });
        } else {
            list.insert(place, object);
        }
        // A stream that the cut left empty draws nothing.
        list.retain(|o| {
            !matches!(&*work.resolve(o), Object::Stream(s) if s.dict.get(b"PCMark").is_none() && s.decoded_within(1 << 16).is_ok_and(|d| blank(&d)))
        });
        work.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), Object::Array(list)))?;
    } else {
        list.retain(|o| *o != object);
        place_on_top(&mut work, p.obj, list, object)?;
    }
    editable_objects(&work, page)?;
    *doc = work;
    Ok(())
}

/// The first and last operator of the paragraph that operator `op` is part of, or `op` alone.
fn whole_object(doc: &Document, page: usize, op: usize) -> Result<(usize, usize), EditError> {
    for block in 0..crate::text_blocks(doc, page)?.len() {
        let ops = crate::text::paragraph_ops(doc, page, &[block], false)?;
        if ops.contains(&op)
            && let (Some(a), Some(b)) = (ops.first(), ops.last())
        {
            return Ok((*a, *b));
        }
    }
    Ok((op, op))
}

/// The marked-content sequence that holds `own` and paints nothing else, if there is one: its tag
/// moves with the object.
fn own_tag(paint: &PagePaint, own: &BTreeSet<usize>) -> Option<(usize, usize)> {
    let (first, last) = (*own.first()?, *own.last()?);
    let mut open = Vec::new();
    for (i, op) in paint.ops.iter().enumerate() {
        if op.is("BDC") || op.is("BMC") {
            open.push(i);
        } else if op.is("EMC")
            && let Some(start) = open.pop()
            && start < first
            && i > last
        {
            let alone = open.is_empty() && paint.painted.iter().all(|e| own.contains(&e.op) || e.op < start || e.op > i);
            return alone.then_some((start, i));
        }
    }
    None
}

/// The operators before which the page's content can be cut in two: outside text objects, paths and
/// marked content, and never inside an added item or a mark, which keep their stream whole.
fn cut_points(doc: &Document, paint: &PagePaint, pieces: &pdfcraft_content::Pieces) -> Result<Vec<usize>, EditError> {
    let whole: Vec<bool> = paint
        .streams
        .iter()
        .map(|s| {
            let kinds = [MarkKind::HeaderFooter, MarkKind::Watermark, MarkKind::Background, MarkKind::PrinterMarks, MarkKind::Bates];
            stream_tag(doc, &s.entry).is_some_and(|t| t == "Added" || kinds.iter().any(|k| k.tag() == t))
        })
        .collect();
    let (mut text, mut path, mut marked, mut depth) = (false, false, 0usize, 0usize);
    let mut cuts = Vec::new();
    let mut stream = None;
    for (i, op) in paint.ops.iter().enumerate() {
        let (from, to) = pieces.pieces_of(op);
        let starts = stream != Some(from);
        stream = Some(to);
        if !text && !path && marked == 0 && (starts || !whole.get(from).copied().unwrap_or(false)) {
            cuts.push(i);
        }
        match op.op.as_slice() {
            b"BT" => text = true,
            b"ET" => text = false,
            b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re" | b"W" | b"W*" => path = true,
            b"n" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" => path = false,
            b"BDC" | b"BMC" => marked = marked.saturating_add(1),
            b"EMC" => marked = marked.saturating_sub(1),
            b"q" => depth = depth.saturating_add(1),
            b"Q" => {
                depth = depth.checked_sub(1).ok_or_else(|| refused("the page's graphics state is unbalanced, so its objects can't be reordered"))?
            }
            _ => {}
        }
    }
    Ok(cuts)
}

/// The graphics state in force before operator `at`, as the operators that set it again: one list
/// for the page's own level and one for each `q` still open there. A setting replaced by a later
/// one of its kind is left out, so content cut again and again doesn't grow.
fn state_at(ops: &[Op], at: usize) -> Result<Vec<Vec<Op>>, EditError> {
    fn set(level: &mut Vec<Op>, op: &Op, replaces: &[&str]) {
        level.retain(|o| !replaces.iter().any(|r| o.is(r)));
        level.push(op.clone());
    }
    const FILL: &[&str] = &["g", "rg", "k", "cs", "sc", "scn"];
    const STROKE: &[&str] = &["G", "RG", "K", "CS", "SC", "SCN"];
    let mut levels: Vec<Vec<Op>> = vec![Vec::new()];
    let (mut path, mut clips) = (Vec::new(), false);
    // The text rendering mode of each level, as `Tr` is the only text state that can clip.
    let mut modes: HashMap<usize, i64> = HashMap::new();
    for op in ops.iter().take(at) {
        let depth = levels.len();
        let Some(level) = levels.last_mut() else { return Err(refused("the page's graphics state is unbalanced")) };
        match op.op.as_slice() {
            b"q" => {
                modes.insert(depth.saturating_add(1), modes.get(&depth).copied().unwrap_or(0));
                levels.push(Vec::new());
            }
            b"Q" => {
                if depth > 1 {
                    levels.pop();
                }
            }
            b"m" | b"l" | b"c" | b"v" | b"y" | b"re" | b"h" => path.push(op.clone()),
            b"W" | b"W*" => {
                clips = true;
                path.push(op.clone());
            }
            b"n" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" => {
                if std::mem::take(&mut clips) {
                    level.append(&mut path);
                    level.push(Op::new("n", Vec::new()));
                }
                path.clear();
            }
            b"g" | b"rg" | b"k" | b"cs" => set(level, op, FILL),
            b"sc" | b"scn" => set(level, op, &["sc", "scn"]),
            b"G" | b"RG" | b"K" | b"CS" => set(level, op, STROKE),
            b"SC" | b"SCN" => set(level, op, &["SC", "SCN"]),
            b"gs" => {
                level.retain(|o| o != op);
                level.push(op.clone());
            }
            b"TD" => {
                if let Some([_, y]) = op.nums::<2>() {
                    set(level, &Op::new("TL", vec![Object::Real(-y)]), &["TL"]);
                }
            }
            b"\"" | b"Tj" | b"TJ" | b"'" => {
                if modes.get(&depth).is_some_and(|m| *m >= 4) {
                    return Err(refused("the page uses text as a clipping path, so its objects can't be reordered"));
                }
                if op.is("\"") {
                    for (name, value) in ["Tw", "Tc"].into_iter().zip(op.operands.iter().take(2)) {
                        set(level, &Op::new(name, vec![value.clone()]), &[name]);
                    }
                }
            }
            b"cm" => {
                // Two in a row are one.
                match (level.last().filter(|o| o.is("cm")).and_then(|o| o.nums::<6>()), op.nums::<6>()) {
                    (Some(a), Some(b)) => {
                        level.pop();
                        level.push(Op::new("cm", Matrix(b).then(&Matrix(a)).0.map(Object::Real).to_vec()));
                    }
                    _ => level.push(op.clone()),
                }
            }
            b"Tr" | b"Tf" | b"Tc" | b"Tw" | b"Tz" | b"TL" | b"Ts" | b"w" | b"J" | b"j" | b"M" | b"d" | b"ri" | b"i" => {
                if op.is("Tr") {
                    modes.insert(depth, op.num(0).map_or(0, |m| m as i64));
                }
                let name = String::from_utf8_lossy(&op.op).into_owned();
                set(level, op, &[&name]);
            }
            // What paints, places text or tags content sets no lasting state.
            _ => {}
        }
    }
    Ok(levels)
}
