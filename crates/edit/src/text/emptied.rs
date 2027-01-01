//! What a rewrite leaves empty. A paragraph's rewrite drops the operators that showed its rows
//! and writes the rows anew; the graphics state, the text object and the markers those rows stood
//! in stay behind (`q`, `BT`, a font, a colour, `ET`, `Q`, the `/PCSoft` marker that said the row
//! was the wrap of the one above). Left there, every rewrite of the paragraph added one more empty
//! shell per row, so a paragraph formatted again and again grew the page's content each time and
//! every later edit read more of it (Dokuman: Ctrl+A, then Ctrl+U toggled seven times, took 1.5 s
//! and then 4.4 s, and the file grew by 27 KB a toggle). Worse, the markers of the dropped rows
//! were read with the next row shown after them, so the rewritten paragraph's first row was taken
//! for the wrap of the paragraph above it.
//!
//! [`emptied`] finds what the dropped operators leave with no effect on what is drawn, so the
//! rewrite drops that too. Only what this rewrite emptied is touched: the rest of the page keeps its
//! operators as they were.

use std::collections::HashSet;

use pdfcraft_content::Op;
use pdfcraft_cos::Object;

/// Operators that draw something or that a reader of the page's text needs: never inert.
fn draws(op: &Op) -> bool {
    matches!(
        op.op.as_slice(),
        b"Tj"
            | b"TJ"
            | b"'"
            | b"\""
            | b"S"
            | b"s"
            | b"f"
            | b"F"
            | b"f*"
            | b"B"
            | b"B*"
            | b"b"
            | b"b*"
            | b"sh"
            | b"Do"
            | b"BI"
            | b"ID"
            | b"EI"
            | b"d0"
            | b"d1"
            | b"MP"
            | b"DP"
    )
}

/// A marker a rewrite writes with nothing in it, that means something where it stands: a wrap, a
/// kept break, an empty row.
fn rewrite_marker(op: &Op) -> bool {
    (op.is("BMC") || op.is("BDC")) && matches!(op.name(0), Some(b"PCSoft" | b"PCHard" | b"PCBlank" | b"PCPara"))
}

/// A marked-content sequence a document may point at from elsewhere (its structure tree, by
/// `/MCID`): kept even when empty.
fn referenced(op: &Op) -> bool {
    op.is("BDC") && op.operands.get(1).and_then(Object::as_dict).is_some_and(|d| d.get(b"MCID").is_some())
}

/// Sets state, opens or closes a group, a text object or a marker, or builds a path it doesn't
/// paint: nothing a reader sees, once what it sets is restored.
fn inert(op: &Op) -> bool {
    !draws(op) && !rewrite_marker(op) && !referenced(op)
}

/// The operators of `ops` that dropping `dropped` leaves without effect, given that the rewrite's
/// own operators go in before operator `at`:
/// - the empty `/PCSoft` and `/PCHard` markers of the rows dropped (a marker marks the row shown
///   next after it);
/// - a `q … Q` group, and a marked-content sequence, with nothing left in it that draws;
/// - a text object with nothing left in it that shows, when only inert operators follow it up to
///   the `Q` that restores what it set;
/// - the inner pair of `q q … Q Q`, when nothing between the two `Q`s draws (the outer one
///   restores the same state), so the paragraph's groups don't nest one deeper each time.
///
/// Each of these must hold something dropped (or the rewrite's place): nothing else is touched.
/// What lies around `at` stays where the rewrite's operators depend on it.
pub(crate) fn emptied(ops: &[Op], dropped: &HashSet<usize>, at: usize) -> HashSet<usize> {
    let mut gone = HashSet::new();
    let shows = |op: &Op| matches!(op.op.as_slice(), b"Tj" | b"TJ" | b"'" | b"\"");
    // The markers of rows that are dropped.
    for (i, op) in ops.iter().enumerate() {
        if !(op.is("BMC") || op.is("BDC")) || !matches!(op.name(0), Some(b"PCSoft" | b"PCHard" | b"PCPara")) {
            continue;
        }
        if !ops.get(i + 1).is_some_and(|o| o.is("EMC")) {
            continue;
        }
        let next_show = ops.iter().enumerate().skip(i + 2).find(|(_, o)| shows(o)).map(|(j, _)| j);
        if next_show.is_some_and(|j| dropped.contains(&j)) {
            gone.extend([i, i + 1]);
        }
    }
    // The pairs: groups, text objects and marked content, each with where it closes.
    let mut groups: Vec<(usize, usize)> = Vec::new();
    let mut texts: Vec<(usize, usize)> = Vec::new();
    let mut marks: Vec<(usize, usize)> = Vec::new();
    let (mut q, mut bt, mut mc) = (Vec::new(), None, Vec::new());
    for (i, op) in ops.iter().enumerate() {
        match op.op.as_slice() {
            b"q" => q.push(i),
            b"Q" => {
                if let Some(open) = q.pop() {
                    groups.push((open, i));
                }
            }
            b"BT" => bt = Some(i),
            b"ET" => {
                if let Some(open) = bt.take() {
                    texts.push((open, i));
                }
            }
            b"BMC" | b"BDC" => mc.push(i),
            b"EMC" => {
                if let Some(open) = mc.pop() {
                    marks.push((open, i));
                }
            }
            _ => {}
        }
    }
    // The group a range sits in: the innermost one around it.
    let enclosing = |from: usize, to: usize| groups.iter().filter(|(b, e)| *b < from && to < *e).min_by_key(|(b, e)| e - b).copied();
    let inside_at = |b: usize, e: usize| b < at && at <= e;
    // Each pass can empty what holds the last one's finds; a page's nesting bounds the passes.
    for _ in 0..64 {
        let before = gone.len();
        let dead = |i: usize, gone: &HashSet<usize>| dropped.contains(&i) || gone.contains(&i);
        let quiet = |i: usize, gone: &HashSet<usize>| dead(i, gone) || ops.get(i).is_some_and(inert);
        let touched = |b: usize, e: usize, gone: &HashSet<usize>| (b + 1..e).any(|i| dead(i, gone));
        for &(b, e) in &groups {
            if gone.contains(&b) || inside_at(b, e) || !touched(b, e, &gone) {
                continue;
            }
            if (b + 1..e).all(|i| quiet(i, &gone)) {
                gone.extend(b..=e);
            }
        }
        // Taking a marker away changes nothing drawn. One the rewrite goes into is taken away only
        // when it has no properties (a paragraph marker an earlier rewrite wrote): the rewrite
        // writes its own, and one around it each time would nest them ever deeper.
        for &(b, e) in &marks {
            let Some(open) = ops.get(b) else { continue };
            if gone.contains(&b) || !inert(open) || (inside_at(b, e) && !open.is("BMC")) || !touched(b, e, &gone) {
                continue;
            }
            if (b + 1..e).all(|i| quiet(i, &gone)) {
                gone.extend([b, e]);
            }
        }
        for &(b, e) in &texts {
            if gone.contains(&b) || !touched(b, e, &gone) || !(b + 1..e).all(|i| quiet(i, &gone)) {
                continue;
            }
            // What the text object set (its font, spacing, colour) lasts until the group's `Q`.
            let Some((_, close)) = enclosing(b, e) else { continue };
            if inside_at(b, close) || !(e + 1..close).all(|i| quiet(i, &gone)) {
                continue;
            }
            gone.extend(b..=e);
        }
        for &(b, e) in &groups {
            if gone.contains(&b) || gone.contains(&e) {
                continue;
            }
            if !(touched(b, e, &gone) || inside_at(b, e)) {
                continue;
            }
            let Some((outer_open, outer_close)) = enclosing(b, e) else { continue };
            if gone.contains(&outer_open) || inside_at(e, outer_close) || !(e + 1..outer_close).all(|i| quiet(i, &gone)) {
                continue;
            }
            gone.extend([b, e]);
        }
        if gone.len() == before {
            break;
        }
    }
    // State set around the paragraph that nothing reads any more: what each rewrite restated
    // after its rows, and the groups' openings left after their groups went, piled up there.
    let reach: Vec<usize> = dropped.iter().chain(gone.iter()).copied().chain(std::iter::once(at)).collect();
    if let (Some(&lo), Some(&hi)) = (reach.iter().min(), reach.iter().max()) {
        let lo = enclosing(lo, lo).map_or(lo, |(open, _)| open);
        let hi = enclosing(hi, hi).map_or(hi, |(_, close)| close);
        for i in lo..=hi.min(ops.len().saturating_sub(1)) {
            if dropped.contains(&i) || gone.contains(&i) {
                continue;
            }
            if unread(ops, i, dropped, &gone, at) {
                gone.insert(i);
            }
        }
    }
    gone
}

/// What part of the graphics state an operator sets, when it only sets it (ISO 32000-2 §8.4.4,
/// §9.3): the text state each, the fill and stroke colour, the line's width, cap, join, mitre,
/// dash, rendering intent and flatness.
#[derive(Clone, Copy, PartialEq)]
enum Slot {
    Text(&'static [u8]),
    Fill,
    Stroke,
    Line(&'static [u8]),
}

fn slot(op: &Op) -> Option<Slot> {
    Some(match op.op.as_slice() {
        b"Tc" => Slot::Text(b"Tc"),
        b"Tw" => Slot::Text(b"Tw"),
        b"Tz" => Slot::Text(b"Tz"),
        b"TL" => Slot::Text(b"TL"),
        b"Ts" => Slot::Text(b"Ts"),
        b"Tf" => Slot::Text(b"Tf"),
        b"Tr" => Slot::Text(b"Tr"),
        b"g" | b"rg" | b"k" | b"cs" | b"sc" | b"scn" => Slot::Fill,
        b"G" | b"RG" | b"K" | b"CS" | b"SC" | b"SCN" => Slot::Stroke,
        b"w" => Slot::Line(b"w"),
        b"J" => Slot::Line(b"J"),
        b"j" => Slot::Line(b"j"),
        b"M" => Slot::Line(b"M"),
        b"d" => Slot::Line(b"d"),
        b"ri" => Slot::Line(b"ri"),
        b"i" => Slot::Line(b"i"),
        _ => return None,
    })
}

/// Whether `later` sets all of what `earlier` (of the same slot) set. A colour space (`cs`) sets
/// the colour too; a colour alone (`sc`) leaves the space, so only a colour of the same kind or
/// one that names its space (`g`, `rg`, `k`) replaces a space.
fn replaces(earlier: &Op, later: &Op) -> bool {
    if slot(earlier) != slot(later) {
        return false;
    }
    !matches!((earlier.op.as_slice(), later.op.as_slice()), (b"cs", b"sc" | b"scn") | (b"CS", b"SC" | b"SCN"))
}

/// Whether operator `i` reads `s`. Showing text reads everything; painting a path, an image, a
/// shading or a form everything but the text state; a line move (`T*`) the leading.
fn reads(op: &Op, s: Slot) -> bool {
    match op.op.as_slice() {
        b"Tj" | b"TJ" | b"'" | b"\"" | b"Do" | b"sh" | b"BI" | b"ID" | b"EI" | b"d0" | b"d1" | b"MP" | b"DP" | b"gs" => true,
        b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" => !matches!(s, Slot::Text(_)),
        b"T*" => s == Slot::Text(b"TL"),
        _ => false,
    }
}

/// Whether what operator `i` sets is never read: something sets it again first, or the group it
/// is in ends. Operators dropped or gone are not there; a dropped show still reads (what it
/// leaves behind moves the pen by its advance), and so does the rewrite at `at`. A `1 0 0 1 0 0
/// cm` changes nothing at all.
fn unread(ops: &[Op], i: usize, dropped: &HashSet<usize>, gone: &HashSet<usize>, at: usize) -> bool {
    let Some(op) = ops.get(i) else { return false };
    if op.is("cm") {
        return op.nums::<6>() == Some([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    }
    let Some(s) = slot(op) else { return false };
    // For each group open since `i`: whether it set the slot again (until its `Q`).
    let mut shadowed: Vec<bool> = Vec::new();
    for j in i + 1..ops.len() {
        if j == at && !shadowed.iter().any(|s| *s) {
            return false;
        }
        if gone.contains(&j) {
            continue;
        }
        let Some(o) = ops.get(j) else { break };
        if dropped.contains(&j) {
            if matches!(o.op.as_slice(), b"Tj" | b"TJ" | b"'" | b"\"") && !shadowed.iter().any(|s| *s) {
                return false;
            }
            continue;
        }
        match o.op.as_slice() {
            b"q" => shadowed.push(false),
            b"Q" => {
                if shadowed.pop().is_none() {
                    return true;
                }
            }
            _ if reads(o, s) => {
                if !shadowed.iter().any(|s| *s) {
                    return false;
                }
            }
            _ if replaces(op, o) => match shadowed.last_mut() {
                Some(last) => *last = true,
                None => return true,
            },
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ops(src: &str) -> Vec<Op> {
        pdfcraft_content::parse(src.as_bytes()).ops
    }

    fn kept(src: &str, dropped: &[usize], at: usize) -> String {
        let ops = ops(src);
        let dropped: HashSet<usize> = dropped.iter().copied().collect();
        let gone = emptied(&ops, &dropped, at);
        ops.iter()
            .enumerate()
            .filter(|(i, _)| !dropped.contains(i) && !gone.contains(i))
            .map(|(_, o)| String::from_utf8_lossy(&o.op).into_owned())
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn a_dropped_rows_group_and_marker_go_with_it() {
        // 0 q 1 BT 2 Tf 3 Tm 4 TJ 5 ET 6 Q 7 BDC 8 EMC 9 q 10 BT 11 Tf 12 Tm 13 TJ 14 ET 15 Q
        let src = "q BT /F1 1 Tf 12 0 0 12 10 700 Tm [(a)] TJ ET Q /PCSoft <</N 1>> BDC EMC q BT /F1 1 Tf 12 0 0 12 10 680 Tm [(b)] TJ ET Q";
        assert_eq!(kept(src, &[4, 13], 16), "");
    }

    #[test]
    fn a_kept_rows_group_and_marker_stay() {
        let src = "q BT /F1 1 Tf 12 0 0 12 10 700 Tm [(a)] TJ ET Q /PCSoft <</N 1>> BDC EMC q BT /F1 1 Tf 12 0 0 12 10 680 Tm [(b)] TJ ET Q";
        assert_eq!(kept(src, &[4], 16), "BDC EMC q BT Tf Tm TJ ET Q");
    }

    #[test]
    fn the_state_the_rewrite_is_drawn_in_stays() {
        // The rewrite goes in before the second row's BT (10): its group and what it set stay;
        // its emptied text object goes, as nothing after it up to the group's end uses it.
        let src = "q BT /F1 1 Tf 12 0 0 12 10 700 Tm [(a)] TJ ET Q /PCSoft <</N 1>> BDC EMC q BT /F1 1 Tf 12 0 0 12 10 680 Tm [(b)] TJ ET Q";
        assert_eq!(kept(src, &[4, 13], 10), "q Q");
    }

    #[test]
    fn a_text_object_whose_state_later_text_uses_stays() {
        // 0 q 1 BT 2 Tf 3 TJ 4 ET 5 BT 6 TJ 7 ET 8 Q: the second text object uses the first's font.
        let src = "q BT /F1 12 Tf [(a)] TJ ET BT [(b)] TJ ET Q";
        assert_eq!(kept(src, &[3], 9), "q BT Tf ET BT TJ ET Q");
    }

    #[test]
    fn nested_groups_around_the_rewrite_do_not_deepen() {
        // 0 q 1 cm 2 q 3 rg 4 BT 5 Tf 6 TJ 7 ET 8 Q 9 Q: the rewrite goes in at the BT (4).
        let src = "q 1 0 0 1 0 0 cm q 0 g BT /F1 12 Tf [(a)] TJ ET Q Q";
        assert_eq!(kept(src, &[6], 4), "q g Q");
    }

    #[test]
    fn an_earlier_rewrites_paragraph_marker_around_the_rewrite_goes() {
        // 0 q 1 cm 2 BMC 3 q 4 BT 5 Tf 6 TJ 7 ET 8 Q 9 EMC 10 Q: the rewrite goes in at the BT (4)
        // and writes its own marker.
        let src = "q 1 0 0 1 0 0 cm /P BMC q BT /F1 12 Tf [(a)] TJ ET Q EMC Q";
        assert_eq!(kept(src, &[6], 4), "q Q");
        // An optional content marker stays around it.
        let src = "q 1 0 0 1 0 0 cm /OC /L1 BDC q BT /F1 12 Tf [(a)] TJ ET Q EMC Q";
        assert_eq!(kept(src, &[6], 4), "q BDC EMC Q");
    }

    #[test]
    fn state_restated_after_earlier_rewrites_goes_when_nothing_reads_it() {
        // 0 q 1 cm(identity) 2 Tc 3 RG 4 q 5 BT 6 Tf 7 TJ 8 ET 9 Q 10 Tc 11 RG 12 Tc 13 RG 14 Q
        // 15 BT 16 TJ 17 ET: the old row (7) is dropped and the rewrite goes in at 15 (past
        // the group). The `Tc` and `RG` set before the row's group are read by nothing left; those
        // after it are restored by the group's end.
        let src = "q 1 0 0 1 0 0 cm 0 Tc 0 0 0 RG q BT /F1 12 Tf [(a)] TJ ET Q 0 Tc 0 0 0 RG 0 Tc 0 0 0 RG Q BT [(b)] TJ ET";
        assert_eq!(kept(src, &[7], 15), "BT TJ ET");
        // Read by the rewrite where it goes in: kept.
        assert_eq!(kept(src, &[7], 12), "q Tc RG Q BT TJ ET");
    }

    #[test]
    fn painted_and_referenced_content_stays() {
        let src = "q 0 0 10 10 re f BT /F1 12 Tf [(a)] TJ ET Q /Span <</MCID 3>> BDC EMC";
        // 0 q 1 re 2 f 3 BT 4 Tf 5 TJ 6 ET 7 Q 8 BDC 9 EMC
        assert_eq!(kept(src, &[5], 10), "q re f Q BDC EMC");
    }
}
