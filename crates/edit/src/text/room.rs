//! How far a paragraph of one row may grow to the right (Dokuman): up to the text that stands on its
//! line, and to the side of the table cell or the box it stands in. Its rows say nothing about that,
//! having only one; it ran on to the page's margin, over what stood there or under the next cell.

use std::cell::RefCell;

use pdfcraft_cos::Object;

use super::push::{PagePath, page_paths, transformations};
use super::{Document, EditError, TextBlock, TextLine, content_streams, joined, page_dict};

/// An upright side of something the page draws: where it is across the page, from which height to which.
#[derive(Clone, Copy, Debug)]
struct Side {
    x: f64,
    from: f64,
    to: f64,
    /// Left and right end of what shows of the drawing it is of.
    of: [f64; 2],
}

thread_local! {
    static SIDES: super::held::Store<Vec<Side>> = const { RefCell::new(Vec::new()) };
}

/// The upright sides of all that `page` draws itself, as far as its clips leave them in sight.
fn sides(doc: &Document, page: usize) -> Result<Vec<Side>, EditError> {
    super::held::page_value(doc, page, &SIDES, || {
        let p = page_dict(doc, page)?;
        let ops = super::held::ops(&joined(&content_streams(doc, &p.dict)?));
        let ctms = transformations(&ops);
        let paths = page_paths(doc, page)?;
        let shows = super::boxes::shown(&ops, &paths);
        let mut out = Vec::new();
        for (p, shows) in paths.iter().zip(shows).filter(|(p, _)| p.painted && !p.rule) {
            of_path(p, shows, &ops, &ctms, &mut out);
        }
        Ok(out)
    })
}

/// Adds the sides of path `p`, of which `shows` is in sight.
fn of_path(p: &PagePath, shows: [f64; 4], ops: &[pdfcraft_content::Op], ctms: &[pdfcraft_content::Matrix], out: &mut Vec<Side>) {
    let filled = ops.get(p.paint).is_some_and(|op| !matches!(op.op.as_slice(), b"S" | b"s"));
    let of = [shows[0], shows[2]];
    let mut line = |a: (f64, f64), b: (f64, f64)| {
        let (from, to) = (a.1.min(b.1).max(shows[1]), a.1.max(b.1).min(shows[3]));
        // A filled shape ends where its clip does.
        let x = if filled { a.0.clamp(shows[0].min(shows[2]), shows[2].max(shows[0])) } else { a.0 };
        if (a.0 - b.0).abs() <= 0.5 && to > from && x >= shows[0] - 0.5 && x <= shows[2] + 0.5 {
            out.push(Side { x, from, to, of });
        }
    };
    let (mut start, mut at): (Option<(f64, f64)>, Option<(f64, f64)>) = (None, None);
    for i in &p.ops {
        let (Some(op), Some(ctm)) = (ops.get(*i), ctms.get(*i)) else { return };
        let nums: Vec<f64> = op.operands.iter().filter_map(Object::as_f64).collect();
        let end = nums.last_chunk::<2>().map(|[x, y]| ctm.apply(*x, *y));
        match (op.op.as_slice(), nums.as_slice()) {
            (b"re", [x, y, w, h]) => {
                let corners = [(*x, *y), (x + w, *y), (x + w, y + h), (*x, y + h)].map(|(x, y)| ctm.apply(x, y));
                (0..4).for_each(|k| line(corners[k], corners[(k + 1) % 4]));
            }
            (b"m", _) => (start, at) = (end, end),
            (b"l", _) => {
                if let Some((a, b)) = at.zip(end) {
                    line(a, b);
                }
                at = end;
            }
            (b"h", _) => {
                if let Some((a, b)) = at.zip(start) {
                    line(a, b);
                }
                at = start;
            }
            _ => at = end.or(at),
        }
    }
    if filled && let Some((a, b)) = at.zip(start) {
        line(a, b);
    }
}

/// How far to the right paragraph `at` of `blocks`, of one row, may reach on `page`, where anything ends its
/// room before the page's margin does.
pub(crate) fn row_room(doc: &Document, page: usize, lines: &[TextLine], blocks: &[TextBlock], at: usize) -> Option<f64> {
    let this = blocks.get(at).filter(|b| b.rows.len() == 1 && !b.invisible && b.rotation.abs() < 0.01)?;
    let [left, bottom, right, top] = this.rect;
    let size = this.size.max(1.0);
    let near = size * 0.25;
    let (low, high) = (bottom + (top - bottom) * 0.3, top - (top - bottom) * 0.3);
    let text = lines
        .iter()
        .enumerate()
        .filter(|(i, l)| !this.lines.contains(i) && l.upright() && l.origin.state.render_mode != 3 && !l.text.trim().is_empty())
        .map(|(_, l)| l.rect)
        .filter(|r| r[0] >= right - near && r[1].max(bottom) < r[3].min(top) - (r[3] - r[1]).min(top - bottom) * 0.4)
        .map(|r| r[0] - size * 0.25);
    let sides = sides(doc, page).unwrap_or_default();
    // What is painted right behind the row, no larger than it, is its own (a highlight).
    let own = |s: &Side| (s.of[0] - left).abs() <= near && (s.of[1] - right).abs() <= near && s.to - s.from <= (top - bottom) * 1.5;
    let beside = || sides.iter().filter(|s| s.from <= low && s.to >= high && !own(s));
    let inset = beside().map(|s| left - s.x).filter(|gap| *gap >= -near).reduce(f64::min).unwrap_or(near);
    let drawn = beside().filter(|s| s.x >= right - near).map(|s| s.x - inset.clamp(size * 0.1, size * 0.25));
    text.chain(drawn).reduce(f64::min).map(|edge| edge.max(right))
}

/// How many runs of text on `page` stand over a run of another paragraph. An edit that makes them more typed
/// over its neighbours. Rows set close together touch by their descenders: what counts is the middle half
/// of the letters' height.
pub fn runs_over_others(doc: &Document, page: usize) -> Result<usize, EditError> {
    let lines = super::text_lines(doc, page)?;
    let blocks = super::page_blocks(doc, page, &lines);
    let core = |r: &[f64; 4]| {
        let quarter = (r[3] - r[1]) * 0.25;
        [r[0], r[1] + quarter, r[2], r[3] - quarter]
    };
    let mut runs: Vec<(usize, [f64; 4], Vec<[f64; 4]>)> = Vec::new();
    for (of, b) in blocks.iter().enumerate().filter(|(_, b)| !b.invisible && b.rotation.abs() < 0.01) {
        for l in b.lines.iter().filter_map(|i| lines.get(*i)).filter(|l| !l.text.trim().is_empty()) {
            let ink: Vec<[f64; 4]> = l.ink.iter().map(core).collect();
            if let Some(all) = ink.iter().copied().reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]) {
                runs.push((of, all, ink));
            }
        }
    }
    let meet = |a: &[f64; 4], b: &[f64; 4]| a[2].min(b[2]) - a[0].max(b[0]) > 1.0 && a[3].min(b[3]) - a[1].max(b[1]) > 1.0;
    let over = |(i, a): (usize, &(usize, [f64; 4], Vec<[f64; 4]>))| {
        let others = runs.iter().skip(i + 1).filter(|b| a.0 != b.0 && meet(&a.1, &b.1));
        others.filter(|b| a.2.iter().any(|x| b.2.iter().any(|y| meet(x, y)))).count()
    };
    Ok(runs.iter().enumerate().map(over).sum())
}
