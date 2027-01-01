//! Text stops flowing around a picture (Dokuman): the opposite of `text/wrap.rs`'s `flow_around`
//! for a page whose text was typed into since, so that there is no earlier layout to put back.
//! Each paragraph a picture shortened or parted is laid out again across its column, its rows one
//! under the other, and what lies below it moves up as far as it shrank. A paragraph that went on
//! below a picture because there was no room for it beside the picture comes back up to the
//! paragraph before it.
//!
//! Where that paragraph was before is not kept anywhere, so it is worked out: it comes to the
//! distance its neighbours have from each other. Text that starts well below the text above the
//! picture (a caption typed under a picture that stands alone) was not moved by the picture, and
//! stays.

use pdfcraft_cos::Document;

use super::push::{GAP_ROWS, MIN_GROWTH, Move, Shape, furniture, move_below};
use super::{BlockStyle, EditError, TextBlock, TextLine, Unflow, content_streams, page_blocks, page_dict, text_blocks, text_lines};

/// How far (points) from the edge the flow gives a row beside a picture it may start.
const AT_EDGE: f64 = 1.0;
/// A paragraph starting at most this many rows below a picture went on there because of it.
const BELOW_ROWS: f64 = 3.0;

/// A paragraph the page's own content draws, with where its rows are.
struct Para {
    /// Its letters, and which of the paragraphs with the same letters it is, from the top.
    key: (String, usize),
    index: usize,
    rect: [f64; 4],
    size: f64,
    rows: Vec<[f64; 4]>,
    /// Its first and last baselines.
    first: f64,
    last: f64,
    /// For each row the next one was wrapped from: how wide that one's first word is.
    next_word: Vec<Option<f64>>,
    /// How far apart its rows are, when that can be told.
    step: Option<f64>,
}

impl Para {
    fn row(&self) -> f64 {
        self.step.unwrap_or(self.size * 1.2)
    }
}

/// The paragraphs of `page` that can move, from the top down.
fn paras(doc: &Document, page: usize) -> Result<Vec<Para>, EditError> {
    let streams = content_streams(doc, &page_dict(doc, page)?.dict)?;
    let lines = text_lines(doc, page)?;
    let blocks = page_blocks(doc, page, &lines);
    let fixed = furniture(doc, page, &blocks);
    let own = |l: &TextLine| streams.get(l.stream).is_some_and(|s| crate::place::is_own(doc, &s.entry));
    let mut out: Vec<Para> = blocks
        .iter()
        .enumerate()
        .filter(|(i, b)| !b.invisible && b.rotation.abs() < 0.01 && !fixed.contains(i))
        .filter(|(_, b)| !b.lines.is_empty() && b.lines.iter().all(|i| lines.get(*i).is_some_and(own)))
        .filter_map(|(index, b)| para(index, b, &lines))
        .collect();
    out.sort_by(|a, b| b.rect[3].total_cmp(&a.rect[3]));
    let mut seen = std::collections::HashMap::new();
    for p in &mut out {
        let n = seen.entry(p.key.0.clone()).or_insert(0usize);
        p.key.1 = *n;
        *n += 1;
    }
    Ok(out)
}

fn para(index: usize, b: &TextBlock, lines: &[TextLine]) -> Option<Para> {
    let mut rows = Vec::new();
    let mut baselines = Vec::new();
    for row in &b.rows {
        let members: Vec<&TextLine> = row.iter().filter_map(|i| lines.get(*i)).collect();
        let main = members.iter().max_by_key(|l| l.text.chars().filter(|c| !c.is_whitespace()).count())?;
        let mut rect = members.iter().map(|l| l.rect).reduce(|a, r| [a[0].min(r[0]), a[1].min(r[1]), a[2].max(r[2]), a[3].max(r[3])])?;
        rect[0] = members.iter().map(|l| l.visible_left()).fold(f64::INFINITY, f64::min);
        rows.push(rect);
        baselines.push(main.origin.baseline);
    }
    let size = b.size.max(1.0);
    let next_word = (1..=b.rows.len())
        .map(|i| {
            let line = b.rows.get(i)?.first().and_then(|l| lines.get(*l)).filter(|l| l.soft_break)?;
            line.ink.first().map(|w| w[2] - w[0])
        })
        .collect();
    let step = baselines.windows(2).map(|w| w[0] - w[1]).filter(|d| *d > size * 0.5).fold(f64::INFINITY, f64::min);
    Some(Para {
        key: (b.text.chars().filter(|c| !c.is_whitespace()).collect(), 0),
        index,
        rect: b.rect,
        size,
        first: *baselines.first()?,
        last: baselines.iter().copied().fold(f64::INFINITY, f64::min),
        rows,
        next_word,
        step: (step < size * 2.5).then_some(step),
    })
}

/// The column `all[i]` is set in: between the margins the page says it has, else as wide as the
/// widest of the paragraphs that start at its left edge and those next to it that it lies within.
fn column(all: &[Para], i: usize, margins: Option<[f64; 2]>) -> [f64; 2] {
    let own = [all[i].rect[0], all[i].rect[2]];
    if let Some([l, r]) = margins.filter(|[l, r]| own[0] >= l - 1.0 && own[1] <= r + 1.0) {
        return [l, r];
    }
    let holds = |a: [f64; 2], b: [f64; 2]| a[0] <= b[0] + 1.0 && a[1] >= b[1] - 1.0;
    let like = |n: usize, e: [f64; 2]| (e[0] - own[0]).abs() < 1.0 || (n.abs_diff(i) == 1 && holds(e, own));
    let edges = all.iter().map(|p| [p.rect[0], p.rect[2]]).enumerate();
    edges.filter(|(n, e)| like(*n, *e)).map(|(_, e)| e).fold(own, |a, n| [a[0].min(n[0]), a[1].max(n[1])])
}

/// The margins' inner edges, left and right, of a page that says them.
fn margin_edges(doc: &Document, page: usize) -> Result<Option<[f64; 2]>, EditError> {
    let crop = page_dict(doc, page)?.crop(doc);
    Ok(super::page_margins(doc, page).map(|[_, right, _, left]| [crop[0] + left, crop[2] - right]))
}

/// A paragraph that went on below a picture, and how far its first baseline is to be below the
/// last one of the paragraph before it.
pub(super) struct Parted {
    key: (String, usize),
    distance: f64,
}

/// The paragraphs that went on below one of `pictures` for want of room. `slack`: how much
/// (points) the text above the picture just shrank.
pub(super) fn parted(doc: &Document, page: usize, pictures: &[[f64; 4]], slack: f64) -> Result<Vec<Parted>, EditError> {
    let all = paras(doc, page)?;
    let margins = margin_edges(doc, page)?;
    let mut out = Vec::new();
    for (i, n) in all.iter().enumerate().skip(1) {
        let [l, r] = column(&all, i, margins);
        let Some(above) = all[..i].iter().rposition(|p| p.rect[0] < r && p.rect[2] > l) else { continue };
        let k = &all[above];
        let between: Vec<&[f64; 4]> =
            pictures.iter().filter(|p| p[0] < r && p[2] > l && p[3] > n.rect[3] && p[1] < k.rect[1] && n.rect[3] <= p[1] + 1.0).collect();
        if between.is_empty() {
            continue;
        }
        let top = between.iter().map(|p| p[3]).fold(f64::NEG_INFINITY, f64::max);
        let bottom = between.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
        if k.rect[1] - top > k.row() * GAP_ROWS + slack || bottom - n.rect[3] > n.row() * BELOW_ROWS {
            continue;
        }
        // The distance two neighbours of one size have, with no picture between them.
        let apart = |a: usize, b: usize| {
            let (a, b) = (all.get(a)?, all.get(b)?);
            let d = a.last - b.first;
            let clear = !pictures.iter().any(|p| p[0] < r && p[2] > l && p[3] > b.rect[3] && p[1] < a.rect[1]);
            (clear && (a.size - b.size).abs() < 0.5 && d > b.size * 0.8 && d < b.size * 3.6).then_some(d)
        };
        let distance = above.checked_sub(1).and_then(|p| apart(p, above)).or_else(|| apart(i, i + 1)).unwrap_or_else(|| n.row().max(k.row()));
        out.push(Parted { key: n.key.clone(), distance });
    }
    Ok(out)
}

/// Each of `parted` comes up to its distance from the paragraph before it, and what lies below it
/// with it. `past`: only where that paragraph ends below the lowest of `past`.
pub(super) fn close(doc: &mut Document, page: usize, parted: &[Parted], past: &[[f64; 4]]) -> Result<(), EditError> {
    for p in parted {
        let all = paras(doc, page)?;
        let margins = margin_edges(doc, page)?;
        let Some(i) = all.iter().position(|a| a.key == p.key) else { continue };
        let [l, r] = column(&all, i, margins);
        let n = &all[i];
        let Some(k) = all[..i].iter().rfind(|a| a.rect[0] < r && a.rect[2] > l) else { continue };
        if past.iter().any(|q| k.last > q[1]) {
            continue;
        }
        let up = k.last - p.distance - n.first;
        if up <= MIN_GROWTH {
            continue;
        }
        let top = n.rect[3];
        let shape = Shape { rect: [l.min(n.rect[0]), top, r.max(n.rect[2]), top + up], row: n.row(), baseline: None, text: None };
        let blocks = text_blocks(doc, page)?;
        move_below(doc, page, &blocks, None, &shape, Move::Up(up))?;
    }
    Ok(())
}

/// The text of `page` as it is without `pictures`, which it flows around or makes room below now:
/// see the module's notes. `slack` as for [`parted`]. A paragraph that can't be laid out again
/// stays as it is.
pub(super) fn straighten(doc: &mut Document, page: usize, pictures: &[[f64; 4]], slack: f64) -> Result<(), EditError> {
    if pictures.is_empty() {
        return Ok(());
    }
    let parted = parted(doc, page, pictures, slack)?;
    lay_out_again(doc, page, pictures, |_, _| true)?;
    close(doc, page, &parted, &[])
}

/// The paragraphs that typing above them pushed down past one of `pictures` are laid out again
/// across their column: they have rows beside no picture that are as short as if they were.
pub(super) fn widen(doc: &mut Document, page: usize, pictures: &[[f64; 4]]) -> Result<(), EditError> {
    lay_out_again(doc, page, pictures, |p, edge| {
        let m = super::regions::flow_margin(p.size);
        let free = |row: &[f64; 4]| !pictures.iter().any(|q| row[1] < q[3] + m && row[3] > q[1] - m);
        p.rows.iter().zip(&p.next_word).any(|(row, next)| free(row) && next.is_some_and(|w| row[2] + w + p.size < edge))
    })
}

/// The paragraphs of `page` that one of `pictures` shortened or parted and for which `when` (with
/// the right edge of their column) are laid out as if it were not there.
fn lay_out_again(doc: &mut Document, page: usize, pictures: &[[f64; 4]], when: impl Fn(&Para, f64) -> bool) -> Result<(), EditError> {
    let margins = margin_edges(doc, page)?;
    let all = paras(doc, page)?;
    let moved: Vec<((String, usize), Unflow)> = (0..all.len())
        .filter_map(|i| {
            let [l, r] = column(&all, i, margins);
            let unflow = flowed(&all, i, [l, r], pictures)?;
            when(&all[i], r).then(|| (all[i].key.clone(), unflow))
        })
        .collect();
    for (key, unflow) in moved {
        let Some(index) = paras(doc, page)?.iter().find(|p| p.key == key).map(|p| p.index) else { continue };
        let style = BlockStyle { unflow: Some(unflow), push_below: true, ..Default::default() };
        let mut work = doc.clone();
        if super::rewrite_block(&mut work, page, index, None, &style).is_ok() {
            *doc = work;
        }
    }
    Ok(())
}

/// How many rows below a picture a paragraph it shortened may have been pushed by typing above it.
const PUSHED_ROWS: f64 = 12.0;

/// Where the rows of `all[i]`, set in the column `[l, r]`, go without `pictures`; `None` when none
/// of them shortens or parts it.
fn flowed(all: &[Para], i: usize, [l, r]: [f64; 2], pictures: &[[f64; 4]]) -> Option<Unflow> {
    let p = &all[i];
    let m = super::regions::flow_margin(p.size);
    let near: Vec<&[f64; 4]> = pictures.iter().filter(|q| q[0] - m < r && q[2] + m > l).collect();
    let beside = |row: &[f64; 4]| near.iter().any(|q| row[1] < q[3] + m && row[3] > q[1] - m);
    let across = |a: &[f64; 4], b: &[f64; 4]| a[1] - b[3] > p.size * 0.8 && near.iter().any(|q| q[1] < a[1] && q[3] > b[3]);
    let past = near.iter().any(|q| p.rect[3] <= q[3] + m && p.rect[3] >= q[1] - PUSHED_ROWS * p.row());
    if !past && !p.rows.iter().any(beside) && !p.rows.windows(2).any(|w| across(&w[0], &w[1])) {
        return None;
    }
    // A row that starts where the room beside a picture does, not where the paragraph says.
    let pushed = |row: &[f64; 4]| row[0] > l + AT_EDGE && near.iter().any(|q| (row[0] - q[2] - m).abs() < AT_EDGE);
    let first = &p.rows[0];
    let rest = p.rows.iter().skip(1).filter(|row| !pushed(row)).map(|row| row[0]).fold(f64::INFINITY, f64::min);
    let left = if rest.is_finite() {
        rest
    } else if p.rows.len() > 1 || pushed(first) {
        l
    } else {
        first[0]
    };
    let leading = p.step.or_else(|| {
        let like = |q: &&Para| (q.size - p.size).abs() < 0.5;
        all[..i].iter().rev().chain(&all[i + 1..]).filter(like).find_map(|q| q.step)
    });
    Some(Unflow { first: if pushed(first) { left } else { first[0] }, left, right: r, leading: leading.unwrap_or(p.size * 1.2) })
}
