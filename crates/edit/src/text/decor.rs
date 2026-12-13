//! Underlines, strikethrough lines, superscripts and subscripts of the text a rewrite wrote, told
//! from the page again.
//!
//! An underline is a stroked line beside the text, and nothing in a PDF ties the two. So each
//! line a rewrite draws stands alone in a marked-content sequence, `/PCRule BMC x y m x y l S EMC`,
//! and belongs to the runs shown before it that it runs along. A run knows its lines
//! ([`super::TextLine::underline`], `rules`), and whatever moves, copies, rewrites or deletes
//! the run does the same to them. Earlier versions drew the same line without the sequence: it
//! is recognised only when its place, length, weight and colour are all exactly what this engine
//! draws for the run right before it, so that a table's rule under a text is never taken for one.
//!
//! A superscript's or subscript's glyphs are shown in `/PCSup BMC … EMC` or `/PCSub BMC … EMC`:
//! the text rise alone can't tell one, as moving a paragraph changes it.

use pdfcraft_content::Op;
use pdfcraft_cos::Object;

use super::TextLine;
use super::blocks::TextScript;
use super::interp::{Shown, Ts, to_frame};
use super::lines::fill_color;

/// Where the lines lie from the baseline and how thick they are, in sizes of the run.
pub(super) const UNDERLINE: f64 = -0.12;
pub(super) const STRIKETHROUGH: f64 = 0.32;
pub(super) const WEIGHT: f64 = 0.06;

/// The marked content around one line of [`rule_ops`].
const RULE: &[u8] = b"PCRule";
/// The marked content around one highlight of [`highlight_ops`].
const HIGHLIGHT: &[u8] = b"PCHighlight";
const SUPERSCRIPT: &[u8] = b"PCSup";
const SUBSCRIPT: &[u8] = b"PCSub";

/// How many lines of one page are looked at, and how many shows back from each, so that a hostile
/// page stays bounded.
const MAX_RULES: usize = 4096;
const MAX_LOOK_BACK: usize = 4096;

/// How far off (in sizes) a marked line may lie from where it belongs: only rounding moves it.
const PLACE: f64 = 0.03;
/// The same for a line without its marked content.
const EXACT: f64 = 0.01;

/// The operators that stroke one underline or strikethrough line, in the colour and width in force.
pub(super) fn rule_ops(from: (f64, f64), to: (f64, f64)) -> [Op; 5] {
    let n = pdfcraft_content::num;
    [
        Op::new("BMC", vec![Object::Name(RULE.to_vec())]),
        Op::new("m", vec![n(from.0), n(from.1)]),
        Op::new("l", vec![n(to.0), n(to.1)]),
        Op::new("S", vec![]),
        Op::new("EMC", vec![]),
    ]
}

/// A colour drawn behind a run's letters: a filled box another program (a browser's `<mark>`,
/// a word processor's highlight) or a rewrite ([`highlight_ops`]) painted right before the text.
/// Nothing in a PDF ties the two, so a box counts only when it is as tall as a row of the text in
/// it and that text fills it from end to end ([`HighlightReader`]). It then goes with its runs like
/// an underline: in their `rules`, deleted, moved and drawn again with them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Highlight {
    pub(crate) color: [f64; 3],
    /// Its top and bottom edge above the baseline, in sizes of the run (the bottom is below it).
    pub(crate) top: f64,
    pub(crate) bottom: f64,
}

impl Highlight {
    /// Whether two runs are highlighted alike: the same colour (or both not at all).
    pub(crate) fn same(a: Option<Self>, b: Option<Self>) -> bool {
        match (a, b) {
            (None, None) => true,
            (Some(a), Some(b)) => a.color.iter().zip(b.color).all(|(p, q)| (p - q).abs() < 0.005),
            _ => false,
        }
    }
}

/// The operators that fill one highlight, the box `[x0, y0, x1, y1]` (in the space drawn in), in
/// `color`, leaving the colour in force as it was.
pub(super) fn highlight_ops(color: [f64; 3], [x0, y0, x1, y1]: [f64; 4]) -> [Op; 7] {
    let n = pdfcraft_content::num;
    let [r, g, b] = color;
    let (x, y) = (x0.min(x1), y0.min(y1));
    [
        Op::new("BMC", vec![Object::Name(HIGHLIGHT.to_vec())]),
        Op::new("q", vec![]),
        Op::new("rg", vec![n(r), n(g), n(b)]),
        Op::new("re", vec![n(x), n(y), n((x1 - x0).abs()), n((y1 - y0).abs())]),
        Op::new("f", vec![]),
        Op::new("Q", vec![]),
        Op::new("EMC", vec![]),
    ]
}

/// Puts the operators of `ops` from `from` on, which show text set as `script`, in the marked
/// content that says so; nothing for normal text.
pub(super) fn mark_script(ops: &mut Vec<Op>, from: usize, script: TextScript) {
    let tag = match script {
        TextScript::Normal => return,
        TextScript::Superscript => SUPERSCRIPT,
        TextScript::Subscript => SUBSCRIPT,
    };
    ops.insert(from.min(ops.len()), Op::new("BMC", vec![Object::Name(tag.to_vec())]));
    ops.push(Op::new("EMC", vec![]));
}

/// What the marked-content tag `tag` says of the text in it, if it is one of [`mark_script`].
pub(super) fn marked_script(tag: Option<&[u8]>) -> Option<TextScript> {
    match tag {
        Some(SUPERSCRIPT) => Some(TextScript::Superscript),
        Some(SUBSCRIPT) => Some(TextScript::Subscript),
        _ => None,
    }
}

/// Whether `op` opens marked content of this module around a line or around text: a copy of what
/// is in it keeps it.
pub(crate) fn marks_rule(op: &Op) -> bool {
    op.is("BMC") && (op.name(0) == Some(RULE) || op.name(0) == Some(HIGHLIGHT))
}

pub(crate) fn marks_script(op: &Op) -> bool {
    op.is("BMC") && marked_script(op.name(0)).is_some()
}

/// The script of text at `size` drawn with the rise `rise` (text space) and no marked content:
/// what an earlier version wrote, at exactly its proportions.
pub(super) fn script_of_rise(rise: f64, size: f64) -> TextScript {
    let of = |script: TextScript| (rise / size - script.rise_factor() / script.size_factor()).abs() < 1e-3;
    [TextScript::Superscript, TextScript::Subscript].into_iter().find(|s| size > 0.0 && of(*s)).unwrap_or_default()
}

/// A stroked straight line (or several in one path) that may belong to a text.
pub(super) struct Rule {
    /// The operators that draw it, its marked content included (indexes among the page's).
    ops: Vec<usize>,
    /// The ends of each line in user space.
    segments: Vec<[(f64, f64); 2]>,
    /// Its weight in user space and its colour, when nothing but its looks can tell what it is.
    unmarked: Option<(f64, [f64; 3])>,
}

/// Follows a page's operators for lines drawn right after a text, with nothing else between.
#[derive(Default)]
pub(super) struct RuleReader {
    after_text: bool,
    found: Vec<Rule>,
}

impl RuleReader {
    /// Reads operator `i` of `ops`, `ts` being the state there.
    pub(super) fn read(&mut self, ops: &[Op], i: usize, op: &Op, ts: &Ts) {
        match op.op.as_slice() {
            b"S" => self.found.extend(if self.found.len() < MAX_RULES { rule_at(ops, i, ts, self.after_text) } else { None }),
            b"Tj" | b"TJ" | b"'" | b"\"" => self.after_text = true,
            b"ET" | b"EMC" | b"Tr" | b"q" | b"Q" | b"cm" | b"G" | b"RG" | b"K" | b"CS" | b"SC" | b"SCN" | b"w" | b"m" | b"l" => {}
            _ => self.after_text = false,
        }
    }

    /// Gives each line read to the runs it belongs to.
    pub(super) fn settle(self, shown: &mut [Shown]) {
        for rule in self.found {
            match rule.unmarked {
                None => settle_marked(&rule, shown),
                Some(looks) => settle_unmarked(&rule, looks, shown),
            }
        }
    }
}

/// The line that the `S` at `i` strokes, when the path is nothing but straight lines.
fn rule_at(ops: &[Op], i: usize, ts: &Ts, after_text: bool) -> Option<Rule> {
    let pair = |at: usize| {
        let (m, l) = (ops.get(at)?, ops.get(at + 1)?);
        let ends = [m.nums::<2>().filter(|_| m.is("m"))?, l.nums::<2>().filter(|_| l.is("l"))?];
        let ends = ends.map(|[x, y]| ts.ctm.apply(x, y));
        ends.iter().all(|p| p.0.is_finite() && p.1.is_finite()).then_some(ends)
    };
    let first = i.checked_sub(2)?;
    let last = pair(first)?;
    if let Some(open) = first.checked_sub(1)
        && ops.get(open).is_some_and(|op| op.is("BMC") && op.name(0) == Some(RULE))
        && ops.get(i + 1).is_some_and(|op| op.is("EMC"))
    {
        return Some(Rule { ops: (open..=i + 1).collect(), segments: vec![last], unmarked: None });
    }
    if !after_text || ts.dash.0.iter().any(|d| *d != 0.0) {
        return None;
    }
    let mut segments = vec![last];
    let mut start = first;
    while let Some(ends) = start.checked_sub(2).and_then(pair).filter(|_| segments.len() < MAX_RULES) {
        segments.push(ends);
        start -= 2;
    }
    // A rewrite sets the width right before the first line, so nothing else is in the path.
    if !start.checked_sub(1).and_then(|at| ops.get(at)).is_some_and(|op| op.is("w") || op.is("S")) {
        return None;
    }
    let weight = ts.line_width? * ts.ctm.0[2].hypot(ts.ctm.0[3]);
    Some(Rule { ops: (start..=i).collect(), segments, unmarked: Some((weight, fill_color(&ts.stroke.iter().map(filling_twin).collect::<Vec<_>>()))) })
}

/// The filling twin of a stroke colour operator, for reading its colour.
fn filling_twin(stroke: &Op) -> Op {
    Op { op: stroke.op.to_ascii_lowercase(), ..stroke.clone() }
}

/// How a line from `a` to `b` lies along run `s`: how far its ends are along the baseline, the
/// run's own ends there, and how far it is above the baseline in sizes of the run.
struct Along {
    line: (f64, f64),
    run: (f64, f64),
    up: f64,
    size: f64,
}

impl Along {
    fn of(s: &Shown, [a, b]: [(f64, f64); 2]) -> Option<Self> {
        if s.state.vertical.is_some() || !s.size.is_finite() || s.size <= 0.0 {
            return None;
        }
        let (dir, start, end, across) = s.span();
        let (a, b) = (to_frame(dir, a), to_frame(dir, b));
        let level = (a.1 - b.1).abs() <= s.size * EXACT;
        let ordered = |p: f64, q: f64| (p.min(q), p.max(q));
        level.then(|| Along { line: ordered(a.0, b.0), run: ordered(start, end), up: (a.1 - across) / s.size, size: s.size })
    }

    /// How much of the run the line runs along (points).
    fn shared(&self) -> f64 {
        self.line.1.min(self.run.1) - self.line.0.max(self.run.0)
    }

    /// Whether the line lies where a run's underline (`true`) or strikethrough line (`false`) does.
    fn kind(&self, within: f64) -> Option<bool> {
        [(UNDERLINE, true), (STRIKETHROUGH, false)].into_iter().find(|(up, _)| (self.up - up).abs() < within).map(|(_, under)| under)
    }
}

fn give(s: &mut Shown, under: Option<bool>, ops: &[usize]) {
    match under {
        Some(true) => s.underline = true,
        Some(false) => s.strikethrough = true,
        None => {}
    }
    s.rules.extend(ops);
}

/// The runs shown before operator `at`, the last first.
fn before(shown: &[Shown], at: usize) -> impl Iterator<Item = usize> + use<> {
    (0..shown.partition_point(|s| s.op < at)).rev().take(MAX_LOOK_BACK)
}

/// A marked line belongs to the runs before it that it covers at least half of, at their own
/// height; one that covers none so (it is under the spaces of a run only) goes with the run it
/// touches most, without marking it.
fn settle_marked(rule: &Rule, shown: &mut [Shown]) {
    let (Some(first), Some(ends)) = (rule.ops.first(), rule.segments.first()) else { return };
    let mut covered: Option<(f64, f64)> = None;
    let mut nearest: Option<(usize, f64)> = None;
    for i in before(shown, *first) {
        let Some(s) = shown.get_mut(i) else { continue };
        let Some(along) = Along::of(s, *ends) else { continue };
        let shared = along.shared();
        if shared <= 0.0 {
            continue;
        }
        if along.up.abs() < 1.0 && nearest.is_none_or(|(_, most)| shared > most) {
            nearest = Some((i, shared));
        }
        let Some(under) = along.kind(PLACE).filter(|_| shared >= (along.run.1 - along.run.0) * 0.5) else { continue };
        give(s, Some(under), &rule.ops);
        let all = covered.map_or(along.run, |c| (c.0.min(along.run.0), c.1.max(along.run.1)));
        covered = Some(all);
        // What was drawn at this place earlier still (a copy under this one) has lines of its own.
        let slack = along.size * 0.5;
        if all.0 <= along.line.0 + slack && all.1 >= along.line.1 - slack {
            break;
        }
    }
    if covered.is_none()
        && let Some(s) = nearest.and_then(|(i, _)| shown.get_mut(i))
    {
        give(s, None, &rule.ops);
    }
}

/// A line without marked content belongs to the runs right before it only when each of its
/// lines is exactly what a rewrite draws for them (see the module docs).
fn settle_unmarked(rule: &Rule, (weight, colour): (f64, [f64; 3]), shown: &mut [Shown]) {
    let Some(first) = rule.ops.first() else { return };
    let mut owners: Vec<(usize, bool)> = Vec::new();
    for ends in &rule.segments {
        let mut covered: Option<(f64, f64)> = None;
        let mut whole = false;
        for i in before(shown, *first) {
            let Some(s) = shown.get(i) else { continue };
            let Some(along) = Along::of(s, *ends).filter(|a| a.shared() > 0.0) else { continue };
            let tolerance = along.size * EXACT;
            let thick = (weight - along.size * WEIGHT).abs() < along.size * WEIGHT * 0.03;
            let same_colour = fill_color(&s.state.fill).iter().zip(colour).all(|(a, b)| (a - b).abs() < 0.005);
            // The single-style rewrite ends a line before the spaces the row ends in.
            let reaches = along.run.1 <= along.line.1 + tolerance || s.text.ends_with(' ');
            // Another row of the paragraph, or anything else at another height.
            let Some(under) = along.kind(EXACT) else { continue };
            if !(thick && same_colour && reaches && along.run.0 >= along.line.0 - tolerance) {
                break;
            }
            owners.push((i, under));
            let all = covered.map_or(along.run, |c| (c.0.min(along.run.0), c.1.max(along.run.1)));
            covered = Some(all);
            if all.0 <= along.line.0 + tolerance {
                whole = all.1 >= along.line.1 - tolerance;
                break;
            }
        }
        if !whole {
            return;
        }
    }
    owners.sort_unstable();
    owners.dedup_by_key(|(i, _)| *i);
    for (i, under) in owners {
        if let Some(s) = shown.get_mut(i) {
            give(s, Some(under), &rule.ops);
        }
    }
}

/// A filled box that may be the highlight of the text drawn after it.
struct Fill {
    /// The operators that draw it, its marked content included (indexes among the page's).
    ops: Vec<usize>,
    /// Its boxes in user space (a path of several `re`s has one each).
    rects: Vec<[f64; 4]>,
    color: [f64; 3],
}

/// Follows a page's operators for boxes filled in a colour ([`Highlight`]).
#[derive(Default)]
pub(super) struct HighlightReader {
    found: Vec<Fill>,
}

/// How many text runs after a box are looked at for the text it is behind.
const MAX_LOOK_AHEAD: usize = 512;

impl HighlightReader {
    /// Reads operator `i` of `ops`, `ts` being the state there.
    pub(super) fn read(&mut self, ops: &[Op], i: usize, op: &Op, ts: &Ts) {
        if !matches!(op.op.as_slice(), b"f" | b"F" | b"f*") || self.found.len() >= MAX_RULES {
            return;
        }
        // Nothing but boxes in the path, and turned only by quarter turns at most.
        let mut first = i;
        while first > 0 && ops.get(first - 1).is_some_and(|op| op.is("re")) && i - first < 64 {
            first -= 1;
        }
        if first == i
            || first
                .checked_sub(1)
                .and_then(|at| ops.get(at))
                .is_some_and(|op| matches!(op.op.as_slice(), b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re"))
        {
            return;
        }
        let m = ts.ctm.0;
        if m[1].abs() > 1e-9 || m[2].abs() > 1e-9 {
            return;
        }
        let mut rects = Vec::new();
        for at in first..i {
            let Some([x, y, w, h]) = ops.get(at).and_then(|op| op.nums::<4>()) else { return };
            let (a, b) = (ts.ctm.apply(x, y), ts.ctm.apply(x + w, y + h));
            let rect = [a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1)];
            if !rect.iter().all(|v| v.is_finite()) || rect[2] - rect[0] <= 0.0 || rect[3] - rect[1] <= 0.0 {
                return;
            }
            rects.push(rect);
        }
        let color = fill_color(&ts.fill);
        // A rewrite's own: `/PCHighlight BMC q … rg … re f Q EMC`.
        let tag = |at: usize, name: &str| ops.get(at).is_some_and(|op| op.is(name));
        let marked = first >= 3
            && tag(first - 1, "rg")
            && tag(first - 2, "q")
            && ops.get(first - 3).is_some_and(|op| op.is("BMC") && op.name(0) == Some(HIGHLIGHT))
            && tag(i + 1, "Q")
            && tag(i + 2, "EMC");
        // White covers what is under it, rather than marking the text over it.
        if !marked && color.iter().all(|c| *c > 0.95) {
            return;
        }
        let ops = if marked { (first - 3..=i + 2).collect() } else { (first..=i).collect() };
        self.found.push(Fill { ops, rects, color });
    }

    /// Gives each box read to the runs it is behind, when it is behind text only.
    pub(super) fn settle(self, shown: &mut [Shown]) {
        for fill in self.found {
            let Some(&last) = fill.ops.last() else { continue };
            let from = shown.partition_point(|s| s.op < last);
            let mut owners: Vec<(usize, Highlight)> = Vec::new();
            let behind_text = fill.rects.iter().all(|rect| {
                let mut covered = 0.0;
                let mut runs = Vec::new();
                // Where the text in it starts and ends, and how large it is.
                let (mut left, mut right, mut size) = (f64::INFINITY, f64::NEG_INFINITY, 0.0f64);
                for i in from..shown.len().min(from + MAX_LOOK_AHEAD) {
                    let Some(s) = shown.get(i) else { break };
                    if s.state.vertical.is_some() || !s.size.is_finite() || s.size <= 0.0 || s.text.trim().is_empty() {
                        continue;
                    }
                    let (dir, start, end, baseline) = s.span();
                    // Upright text only, sitting in the box as on a row: the box no taller than
                    // two of its rows, its baseline in the box's lower half.
                    if dir.0 < 0.999 || end <= start {
                        continue;
                    }
                    let height = rect[3] - rect[1];
                    let inside = baseline > rect[1] && baseline - rect[1] < s.size * 0.6 && rect[3] - baseline > s.size * 0.5;
                    let along = end.min(rect[2]) - start.max(rect[0]);
                    if !inside || height > s.size * 2.0 || height < s.size * 0.8 || along < (end - start) * 0.5 {
                        continue;
                    }
                    covered += along;
                    (left, right, size) = (left.min(start), right.max(end), size.max(s.size));
                    runs.push((i, Highlight { color: fill.color, top: (rect[3] - baseline) / s.size, bottom: (rect[1] - baseline) / s.size }));
                }
                // The text fills it, from end to end, as a browser or a word processor draws a
                // highlight: a table cell's shading or a card's band reaches past its words.
                let hugs = (left - rect[0]).abs() <= size * 0.1 && (right - rect[2]).abs() <= size * 0.1;
                let filled = hugs && covered >= (rect[2] - rect[0]) * 0.7;
                if filled {
                    owners.extend(runs);
                }
                filled
            });
            if !behind_text {
                continue;
            }
            for (i, highlight) in owners {
                if let Some(s) = shown.get_mut(i) {
                    s.highlight = Some(highlight);
                    s.rules.extend(&fill.ops);
                }
            }
        }
    }
}

/// The operators of the underlines and strikethrough lines of every line of `lines` that has an
/// operator in `dropped`: what goes with the text taken off the page.
pub(super) fn rules_with(lines: &[TextLine], dropped: &std::collections::HashSet<usize>) -> Vec<usize> {
    lines.iter().filter(|l| l.ops.iter().any(|op| dropped.contains(op))).flat_map(|l| l.rules.iter().copied()).collect()
}

/// Whether `ops` stroke a lone straight line or fill a box anywhere: without one no text has a
/// line or a highlight of its own.
pub(super) fn strokes_lines(ops: &[Op]) -> bool {
    ops.windows(3).any(|w| matches!(w, [m, l, s] if m.is("m") && l.is("l") && s.is("S")))
        || ops.windows(2).any(|w| matches!(w, [r, f] if r.is("re") && (f.is("f") || f.is("F") || f.is("f*"))))
}
