//! The order a person reads a page's text in (Dokuman). A page draws its text in any order: a
//! link after the page it stands on, a heading last, two columns row by row across both. The
//! grouping walks the runs once, forward, so it is given them in reading order:
//!
//! - a run drawn apart from the line it stands in goes to its place in that line ([`seated`]);
//! - paragraphs are listed top to bottom and left to right, column by column, and the pieces of one
//!   that other text was drawn between come together ([`ordered`]).
//!
//! Both start from the order of drawing and change only what contradicts it, so a page drawn in
//! reading order comes out as it would without them. Turned, invisible and right-to-left text
//! keeps its place.

use std::collections::BTreeSet;

use super::{HashMap, TextBlock, TextLine};
use crate::text::ids::{ADOPTED, read_before};
use crate::text::row_style::share_family;

/// How wide (in its text's size) a row must at least be to be one of running text, rather than a
/// label or a number in a table or a drawing.
const PROSE: f64 = 12.0;

/// How wide (in its text's size) a column of running text is at least.
const COLUMN: f64 = 16.0;

/// The widest gap (in the text's size) that is still a space between two words.
const WORD_SPACE: f64 = 0.6;

/// How far apart (in the text's size) the rows of one paragraph are at most, where the paragraph has
/// no two rows that say it.
const ROW_STEP: f64 = 1.7;

/// How a row that comes after another in reading order relates to the paragraph before it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Joint {
    /// Where its rows stand says whether it goes on with it.
    Ask,
    /// It is known to go on with it.
    Same,
    /// It is known to start a paragraph.
    Apart,
}

fn overlap(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[1].min(b[1]) - a[0].max(b[0])
}

/// A row as the order is found from: upright, visible text only.
struct Row {
    left: f64,
    right: f64,
    baseline: f64,
    size: f64,
    /// How wide its first word is.
    word: f64,
    /// It reads as running text: mostly letters, with no gap of a table or a tab in it.
    running: bool,
    /// Its first run in the order of drawing.
    drawn: usize,
}

impl Row {
    fn of(row: &[usize], lines: &[TextLine]) -> Option<Row> {
        let runs = || row.iter().filter_map(|i| lines.get(*i));
        if !runs().all(|l| l.upright() && !super::grouping::invisible(l)) {
            return None;
        }
        let ink = || runs().flat_map(|l| l.ink.iter());
        let left = ink().map(|w| w[0]).reduce(f64::min)?;
        let right = ink().map(|w| w[2]).reduce(f64::max)?;
        let main = runs().max_by(|a, b| (a.rect[2] - a.rect[0]).total_cmp(&(b.rect[2] - b.rect[0])))?;
        let size = main.size.max(1.0);
        let word = super::grouping::first_word_width(runs(), size).unwrap_or(right - left);
        let mut words: Vec<[f64; 2]> = ink().map(|w| [w[0], w[2]]).collect();
        words.sort_by(|a, b| a[0].total_cmp(&b[0]));
        // The first gap may be the one after an item's bullet or number.
        let gapped = words.windows(2).skip(1).any(|w| w[1][0] - w[0][1] > size * 1.5);
        let (letters, all) = runs()
            .flat_map(|l| l.text.chars())
            .filter(|c| !c.is_whitespace())
            .fold((0usize, 0usize), |(l, n), c| (l + usize::from(c.is_alphabetic()), n + 1));
        let drawn = row.iter().copied().min()?;
        let row = Row { left, right, baseline: main.frame_origin().1, size, word, running: !gapped && letters * 2 >= all, drawn };
        [row.left, row.right, row.baseline, row.size].iter().all(|v| v.is_finite()).then_some(row)
    }

    fn width(&self) -> f64 {
        self.right - self.left
    }

    /// Whether `next` starts with a word this row had no room for, in a column that ends at `edge`.
    fn wraps_into(&self, next: &Row, edge: f64) -> bool {
        next.word + self.size * 0.25 > edge - self.right
    }
}

/// `rows` (each a list of runs drawn one after the other) with every row that stands in the line of
/// another, at most a word space from it, put to its place there: the order of the runs, and the
/// runs that so follow the one before them in their line. `None` when no row does.
///
/// Only in running text: one of the two rows, or the row drawn just before or after it, is as wide
/// as a row of a paragraph, or the page's numbers say that both are of one. The cells of a table and
/// the labels of a drawing stay as they are.
pub(super) fn seated(rows: &[Vec<usize>], lines: &[TextLine]) -> Option<(Vec<usize>, Vec<usize>)> {
    let boxes: Vec<Option<Row>> = rows.iter().map(|row| Row::of(row, lines)).collect();
    let mut level: Vec<usize> = (0..rows.len()).filter(|i| boxes.get(*i).is_some_and(Option::is_some)).collect();
    let at = |i: usize| boxes.get(i).and_then(Option::as_ref);
    level.sort_by(|a, b| at(*b).map(|r| r.baseline).unwrap_or(0.0).total_cmp(&at(*a).map(|r| r.baseline).unwrap_or(0.0)));
    let prose = |i: usize| {
        let Some(own) = at(i) else { return false };
        let like = |j: usize| at(j).is_some_and(|r| r.width() > r.size * PROSE && (r.size - own.size).abs() < 0.1);
        like(i) || i.checked_sub(1).is_some_and(like) || like(i.saturating_add(1))
    };
    // Runs an edit has just written have their paragraph's number only lent to them.
    let number = |l: &TextLine| l.para.map(|id| id & !ADOPTED);
    let mut after: HashMap<usize, usize> = HashMap::new();
    let mut before: HashMap<usize, usize> = HashMap::new();
    for (k, &a) in level.iter().enumerate() {
        let Some(left) = at(a) else { continue };
        // The nearest row that starts where this one ends, on its baseline.
        let near = |b: &&usize| at(**b).is_some_and(|r| (r.baseline - left.baseline).abs() < left.size * 0.2);
        let (up, down) = level.split_at(k);
        let beside = up.iter().rev().take_while(near).chain(down.iter().skip(1).take_while(near)).copied();
        let gap = |b: usize| at(b).map_or(f64::INFINITY, |r| r.left - left.right);
        let fits = |b: &usize| (-left.size * 0.1..left.size * WORD_SPACE).contains(&gap(*b));
        let Some(b) = beside.filter(fits).min_by(|x, y| gap(*x).total_cmp(&gap(*y))) else { continue };
        let Some(right) = at(b) else { continue };
        let (Some(ra), Some(rb)) = (rows.get(a), rows.get(b)) else { continue };
        let runs = ra.last().and_then(|i| lines.get(*i)).zip(rb.first().and_then(|i| lines.get(*i)));
        // Drawn one after the other, they were not joined for a reason of their own.
        if b == a + 1
            || (left.size - right.size).abs() > left.size * 0.05
            || !runs.is_some_and(|(x, y)| level_runs(x, y) && super::grouping::same_layer(x, y))
            || !share_family(ra, rb, lines)
            // Numbers say what is one paragraph, once the page has them.
            || runs.is_some_and(|(x, y)| number(x) != number(y))
            || !(prose(a) || prose(b) || runs.is_some_and(|(x, y)| x.para.is_some() && number(x) == number(y)))
            || before.contains_key(&b)
        {
            continue;
        }
        after.insert(a, b);
        before.insert(b, a);
    }
    if after.is_empty() {
        return None;
    }
    let mut order = Vec::with_capacity(lines.len());
    let mut follows = Vec::new();
    let mut done = vec![false; rows.len()];
    for i in 0..rows.len() {
        if done.get(i).copied().unwrap_or(true) {
            continue;
        }
        // The whole line, from its first piece.
        let mut piece = i;
        while let Some(previous) = before.get(&piece).filter(|p| **p != i) {
            piece = *previous;
        }
        let mut next = Some(piece);
        while let Some(p) = next {
            if let Some(d) = done.get_mut(p) {
                *d = true;
            }
            let row = rows.get(p).map(Vec::as_slice).unwrap_or_default();
            if before.contains_key(&p) {
                follows.extend(row.first().copied());
            }
            order.extend_from_slice(row);
            next = after.get(&p).copied().filter(|n| !done.get(*n).copied().unwrap_or(true));
        }
    }
    Some((order, follows))
}

/// Whether `next` stands on `run`'s baseline right after it, in its size: not a fraction's lower half.
fn level_runs(run: &TextLine, next: &TextLine) -> bool {
    let size = run.size.min(next.size).max(1.0);
    (run.frame_origin().1 - next.frame_origin().1).abs() < size * 0.2
        && (run.size - next.size).abs() < size * 0.05
        && (-size * 0.1..size * WORD_SPACE).contains(&(next.frame_rect()[0] - run.frame_rect()[2]))
}

/// Two columns of running text side by side: every row between `bottom` and `top` ends left of
/// `edge` or starts at it or right of it.
struct Columns {
    edge: f64,
    /// Where the left one starts and the right one ends.
    sides: [f64; 2],
    top: f64,
    bottom: f64,
}

/// The columns of running text on a page, found from the white strips between its `rows`: a strip
/// ends at a left edge several rows start at, and runs as far up and down as no row crosses it.
/// Each side of it must read as running text: several rows, as wide as such rows are, that mostly
/// fill their column and in places end because the next word did not fit. The cells of a table
/// do not.
fn columns(rows: &[&Row]) -> Vec<Columns> {
    const LEAST: usize = 4;
    // A white band this high (in the size of the page's running text) across both columns ends them:
    // what is under it is read after both.
    const BAND: f64 = 2.6;
    let mut starts: Vec<f64> = rows.iter().map(|r| r.left).collect();
    starts.sort_by(f64::total_cmp);
    let edges = starts.chunk_by(|a, b| b - a < 0.5).filter(|same| same.len() >= LEAST).filter_map(|same| same.first().copied());
    let mut down: Vec<&Row> = rows.to_vec();
    down.sort_by(|a, b| b.baseline.total_cmp(&a.baseline));
    let body = body_size(rows);
    let mut out = Vec::new();
    for edge in edges {
        let mut from = 0;
        let clear = |r: &Row| r.right < edge - r.size * 0.7 || r.left >= edge - 0.5;
        let near = |a: &Row, b: &Row| a.baseline - b.baseline < body * BAND;
        for zone in down.chunk_by(|a, b| clear(a) && clear(b) && near(a, b)) {
            let start = from;
            from += zone.len();
            let on_right = zone.iter().filter(|r| r.left >= edge - 0.5).count();
            if on_right < LEAST || zone.len() - on_right < LEAST {
                continue;
            }
            let zone = running_part(zone, edge);
            let zone = without_heading(zone, down.get(start + zone.len()).copied());
            let zone = without_line_above(zone, edge);
            let (left, right): (Vec<&Row>, Vec<&Row>) = zone.iter().partition(|r| r.left < edge - 0.5);
            let (left, right) = (Side::of(&left, false), Side::of(&right, true));
            let (cells, left, right) = ([left.cells, right.cells], left.rows, right.rows);
            let Some(last) = zone.last() else { continue };
            // The first row may stand beside a larger one, on a baseline a little lower.
            let top = zone.iter().map(|r| r.baseline + r.size).fold(f64::NEG_INFINITY, f64::max);
            if beside(&left, &right, cells) && side_by_side(&left, &right) {
                let sides = [left.iter().map(|r| r.left).fold(edge, f64::min), right.iter().map(|r| r.right).fold(edge, f64::max)];
                out.push(Columns { edge, sides, top, bottom: last.baseline - last.size });
            }
        }
    }
    out
}

/// The size most of the text in `rows` is set in: half of its width is in no larger one.
fn body_size(rows: &[&Row]) -> f64 {
    let mut sizes: Vec<[f64; 2]> = rows.iter().map(|r| [r.size, r.width()]).collect();
    sizes.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let mut left = sizes.iter().map(|s| s[1]).sum::<f64>() / 2.0;
    let middle = sizes.iter().find(|s| {
        left -= s[1];
        left <= 0.0
    });
    middle.map_or(1.0, |s| s[0])
}

/// `zone` (rows from the top, in two columns at `edge`) as far down as it is running text: to the
/// last row that fills its column, and the rows that follow that one closely (the end of its
/// paragraph, or of the other column's). A figure under the columns has a caption and labels that
/// leave the strip between them free too, and is read after both.
fn running_part<'a, 'b>(zone: &'b [&'a Row], edge: f64) -> &'b [&'a Row] {
    let on_right = |r: &Row| r.left >= edge - 0.5;
    let widest = |right: bool| zone.iter().filter(|r| on_right(r) == right).map(|r| r.width()).fold(0.0, f64::max);
    let widths = [widest(false), widest(true)];
    let fills = |r: &Row| r.running && r.width() > widths[usize::from(on_right(r))] * 0.8;
    let Some(last) = zone.iter().rposition(|r| fills(r)) else { return zone };
    let mut end = last + 1;
    while let Some(row) = zone.get(end) {
        let above = zone.get(..end).unwrap_or_default().iter().rev().find(|r| on_right(r) == on_right(row));
        if !above.is_some_and(|a| a.baseline - row.baseline < row.size * ROW_STEP) {
            break;
        }
        end += 1;
    }
    zone.get(..end).unwrap_or(zone)
}

/// `zone` (rows from the top, in two columns) without its last row when that is the heading of the
/// text across both columns under it (`next`): nearer to that than to the text above it.
fn without_heading<'a, 'b>(zone: &'b [&'a Row], next: Option<&Row>) -> &'b [&'a Row] {
    match (zone, next) {
        ([rest @ .., above, last], Some(next)) if above.baseline - last.baseline > (last.baseline - next.baseline) * 1.2 => {
            zone.get(..rest.len() + 1).unwrap_or(zone)
        }
        _ => zone,
    }
}

/// `zone` (rows from the top, in two columns at `edge`) without the rows over both columns (a line of
/// `Sign here`, `Signature` and `Date`) that the page draws first, on both sides of the strip, before it
/// draws the left column and then the right one.
fn without_line_above<'a, 'b>(zone: &'b [&'a Row], edge: f64) -> &'b [&'a Row] {
    // More rows than this are no line of labels.
    const MOST: usize = 12;
    let on_right = |r: &&&Row| r.left >= edge - 0.5;
    let first = |rows: &[&Row], right: bool| rows.iter().filter(|r| on_right(r) == right).map(|r| r.drawn).min();
    let last = |rows: &[&Row], right: bool| rows.iter().filter(|r| on_right(r) == right).map(|r| r.drawn).max();
    let drawn_before = |above: &[&Row], below: &[&Row]| {
        let over_both = last(above, false).zip(last(above, true)).zip(first(below, false)).is_some_and(|((l, r), next)| l.max(r) < next);
        let columns = [false, true].map(|right| below.iter().filter(|r| on_right(r) == right).count() > 2) == [true; 2];
        over_both && columns && last(below, false).zip(first(below, true)).is_some_and(|(left, right)| left < right)
    };
    let cut = (1..zone.len().min(MOST)).find(|at| zone.split_at_checked(*at).is_some_and(|(above, below)| drawn_before(above, below)));
    zone.get(cut.unwrap_or(0)..).unwrap_or(zone)
}

/// The column next to a white strip.
struct Side {
    rows: Vec<Row>,
    /// What stands on this side of the strip reads as the cells of a table.
    cells: bool,
}

impl Side {
    /// Of the rows (from the top) on one side of a strip, left or right of it, those of the column
    /// beside it: of several at one height only the one at the strip. Where most have several, they
    /// are the cells of a table, unless the others stand beyond this column and are columns of running
    /// text themselves, or stand on lines of their own.
    fn of(side: &[&Row], on_right: bool) -> Side {
        let level = |a: &&Row, b: &&Row| (a.baseline - b.baseline).abs() < a.size * 0.4;
        let at_strip = |r: &&&Row| if on_right { r.left } else { -r.right };
        let nearest = |rows: &[&Row]| -> Vec<Row> {
            rows.chunk_by(level).filter_map(|band| band.iter().min_by(|a, b| at_strip(a).total_cmp(&at_strip(b)))).map(|r| Row { ..**r }).collect()
        };
        // Where the column beside the strip ends away from it.
        let end = if on_right {
            let start = side.iter().map(|r| r.left).fold(f64::INFINITY, f64::min);
            side.iter().filter(|r| r.left < start + r.size * 3.0).map(|r| r.right).fold(start, f64::max)
        } else {
            let start = side.iter().map(|r| r.right).fold(f64::NEG_INFINITY, f64::max);
            side.iter().filter(|r| r.right > start - r.size * 3.0).map(|r| r.left).fold(start, f64::min)
        };
        let (own, beyond): (Vec<&Row>, Vec<&Row>) = side.iter().copied().partition(|r| if on_right { r.left < end } else { r.right > end });
        let rows = nearest(&own);
        let (many, all) = own.chunk_by(level).fold((0, 0), |(m, n), band| (m + usize::from(band.len() > 1), n + 1));
        let further = || {
            let next = Side::of(&beyond, on_right);
            !next.cells && runs_on(&next.rows).1
        };
        let apart = || rows.iter().filter(|r| beyond.iter().any(|o| (o.baseline - r.baseline).abs() < 0.5)).count() * 2 <= rows.len();
        let cells = many * 4 > all || (!beyond.is_empty() && !further() && !apart());
        Side { rows, cells }
    }
}

/// Whether both read as columns: one of running text and nothing else, the other too or with other
/// things in it than its running text (a chart and its labels over a note). `cells` says which of
/// them has several texts in most of its rows.
fn beside(left: &[Row], right: &[Row], cells: [bool; 2]) -> bool {
    let (l, r) = (runs_on(left), runs_on(right));
    let sure = [l.1 && !cells[0], r.1 && !cells[1]];
    // Rows that stand level across the strip, where one side is not plain running text, are those of
    // a table.
    let level = |a: &[Row], b: &[Row]| a.iter().filter(|r| b.iter().any(|o| (o.baseline - r.baseline).abs() < 0.5)).count() * 2 > a.len();
    l.0 && r.0 && (sure == [true; 2] || (sure != [false; 2] && !level(left, right) && !level(right, left)))
}

/// Whether `rows` (one column, from the top) have running text in them, and whether they are
/// nothing else.
fn runs_on(rows: &[Row]) -> (bool, bool) {
    let left = rows.iter().map(|r| r.left).fold(f64::INFINITY, f64::min);
    let edge = rows.iter().map(|r| r.right).fold(f64::NEG_INFINITY, f64::max);
    let mut sizes: Vec<f64> = rows.iter().map(|r| r.size).collect();
    let mut widths: Vec<f64> = rows.iter().map(Row::width).collect();
    sizes.sort_by(f64::total_cmp);
    widths.sort_by(f64::total_cmp);
    let (Some(size), Some(width)) = (sizes.get(sizes.len() / 2), widths.get(widths.len() / 2)) else { return (false, false) };
    let wraps = rows
        .windows(2)
        .filter(|w| w[0].baseline - w[1].baseline < w[0].size * ROW_STEP && w[0].width() > size * PROSE * 0.5 && w[0].wraps_into(&w[1], edge));
    let running = rows.iter().filter(|r| r.running).count();
    let wraps = wraps.count();
    let some = rows.len() >= 4 && edge - left > size * COLUMN && wraps >= 2;
    (some, some && wraps >= 3 && running * 4 >= rows.len() * 3 && *width > (edge - left) * 0.5)
}

/// Whether the two columns stand beside each other for a few rows at least.
fn side_by_side(left: &[Row], right: &[Row]) -> bool {
    let reach = |rows: &[Row]| Some([rows.last()?.baseline, rows.first()?.baseline]);
    reach(left).zip(reach(right)).is_some_and(|(a, b)| overlap(a, b) > left.first().map_or(0.0, |r| r.size) * 2.0)
}

/// What is known of a paragraph when the page's paragraphs are put in order.
struct Piece {
    rect: [f64; 4],
    size: f64,
    /// Its rows; empty when it is turned, invisible or right-to-left.
    rows: Vec<Row>,
    /// It takes part in the order from left to right.
    rightward: bool,
    upright: bool,
}

/// Whether `a` stands above `b`, in its column.
fn stands_over(a: &Piece, b: &Piece) -> bool {
    let (ra, rb) = (a.rect, b.rect);
    if ra[1] < rb[1] {
        return false;
    }
    let (width, height) = ((ra[2] - ra[0]).min(rb[2] - rb[0]), (ra[3] - ra[1]).min(rb[3] - rb[1]));
    // The boxes of two rows set close overlap by what their letters reach above and below.
    ra[1] >= rb[3] - height.min(a.size.min(b.size)) * 0.3 && overlap([ra[0], ra[2]], [rb[0], rb[2]]) > width * 0.5
}

/// Whether a reader comes to `a` before `b`: it lies wholly above it in the same column, or left of
/// it in the same band.
fn reads_before(a: &Piece, b: &Piece) -> bool {
    if !(a.upright && b.upright) {
        return false;
    }
    let (ra, rb) = (a.rect, b.rect);
    let height = (ra[3] - ra[1]).min(rb[3] - rb[1]);
    let above = stands_over(a, b);
    let left = a.rightward && b.rightward && ra[2] <= rb[0] + 0.5 && overlap([ra[1], ra[3]], [rb[1], rb[3]]) > height * 0.5;
    above || left
}

/// The pieces on the topmost line of the page (`up` 1, its running head) or the lowest (-1, its
/// foot), when they are single rows with all the other text wholly below (or above) them: every
/// part of a running head is read before the page's text, also one with none of that text under it.
fn edge_band(pieces: &[Piece], single: &[bool], up: f64) -> Vec<usize> {
    // Boxes as if the page were upside down, for its foot.
    let reach = |p: &Piece| if up > 0.0 { [p.rect[1], p.rect[3]] } else { [-p.rect[3], -p.rect[1]] };
    let upright = || pieces.iter().enumerate().filter(|(_, p)| p.upright);
    let Some(outermost) = upright().map(|(_, p)| reach(p)).max_by(|a, b| a[1].total_cmp(&b[1])) else { return Vec::new() };
    let on_it = |p: &Piece| overlap(reach(p), outermost) > (outermost[1] - outermost[0]) * 0.5;
    let inner = upright().filter(|(_, p)| !on_it(p)).map(|(_, p)| reach(p)[1]).fold(f64::NEG_INFINITY, f64::max);
    let band: Vec<usize> = upright().filter(|(_, p)| on_it(p)).map(|(i, _)| i).collect();
    let clear = band.iter().all(|i| single.get(*i) == Some(&true) && pieces.get(*i).is_some_and(|p| reach(p)[0] >= inner));
    // Each under (or over) text of its size that starts at its left edge, they are the last rows of
    // columns.
    let of_column = |i: &usize| {
        let Some(p) = pieces.get(*i) else { return false };
        upright().any(|(j, other)| !band.contains(&j) && (other.rect[0] - p.rect[0]).abs() < 1.0 && (other.size - p.size).abs() < 0.1)
    };
    let clear = clear && !band.iter().all(of_column);
    if clear { band } else { Vec::new() }
}

/// A part of a page put in reading order.
pub(super) enum Part {
    /// A paragraph as it was grouped, by its index.
    Whole(usize),
    /// Rows to group anew, each with how it goes on from the row before it.
    Rows(Vec<(Vec<usize>, Joint)>),
}

/// `blocks` in reading order. `None` when they are in that order already and no paragraph of them is
/// in pieces.
pub(super) fn ordered(blocks: &[TextBlock], lines: &[TextLine]) -> Option<Vec<Part>> {
    let pieces: Vec<Piece> = blocks.iter().map(|block| piece(block, lines)).collect();
    let all: Vec<&Row> = pieces.iter().flat_map(|p| &p.rows).collect();
    let columns = columns(&all);
    // The column pair both stand in, the first in its left one and the second in its right one.
    let inside = |p: &Piece, c: &Columns| p.upright && p.rect[3] <= c.top + 1.0 && p.rect[1] >= c.bottom - 1.0;
    let column_before =
        |a: &Piece, b: &Piece| columns.iter().any(|c| a.rect[2] <= c.edge && b.rect[0] >= c.edge - 1.0 && inside(a, c) && inside(b, c));
    // One of them stands in such a pair, and the other under it (or over it): that is read after
    // (before) both columns, also where it stands under only one.
    let across = |p: &Piece, c: &Columns| p.upright && overlap([p.rect[0], p.rect[2]], c.sides) > 0.0;
    let zone_before = |a: &Piece, b: &Piece| {
        columns
            .iter()
            .any(|c| (inside(a, c) && across(b, c) && b.rect[3] <= c.bottom + 1.0) || (inside(b, c) && across(a, c) && a.rect[1] >= c.top - 1.0))
    };
    let column_before = |a: &Piece, b: &Piece| column_before(a, b) || (!column_before(b, a) && zone_before(a, b));
    let chains = chains(blocks, &pieces, lines);
    // Each chain as one piece.
    let whole: Vec<Piece> = chains
        .iter()
        .map(|chain| {
            let of = || chain.iter().filter_map(|i| pieces.get(*i));
            Piece {
                rect: of().map(|p| p.rect).reduce(super::union).unwrap_or_default(),
                size: of().map(|p| p.size).next().unwrap_or_default(),
                rows: of().flat_map(|p| &p.rows).map(|r| Row { ..*r }).collect(),
                rightward: of().all(|p| p.rightward),
                upright: of().all(|p| p.upright),
            }
        })
        .collect();
    let single: Vec<bool> =
        chains.iter().map(|chain| chain.iter().filter_map(|i| blocks.get(*i)).map(|b| b.rows.len()).sum::<usize>() == 1).collect();
    let edges = [edge_band(&whole, &single, 1.0), edge_band(&whole, &single, -1.0)];
    let [on_top, at_foot] = edges.map(|band| (0..whole.len()).map(|i| band.contains(&i)).collect::<Vec<bool>>());
    let outer = |i: usize, j: usize| {
        (on_top.get(i) == Some(&true) && on_top.get(j) != Some(&true)) || (at_foot.get(j) == Some(&true) && at_foot.get(i) != Some(&true))
    };
    let ids: Vec<Option<u64>> = chains.iter().map(|chain| chain.first().and_then(|i| blocks.get(*i)).and_then(|b| b.id)).collect();
    let in_order_by = |numbers: bool| {
        sorted(stacks(&whole), |i, j| {
            let (Some(a), Some(b)) = (whole.get(i), whole.get(j)) else { return false };
            if !(a.upright && b.upright) {
                return false;
            }
            // Once the page is numbered the order is kept: a paragraph cut down to a few words would
            // no longer make a column. Not for one that has been moved over (or under) another.
            let id = |chain: usize| ids.get(chain).copied().flatten();
            if let Some(first) = id(i).zip(id(j)).filter(|_| numbers).and_then(|(a, b)| read_before(a, b)) {
                return if first { !stands_over(b, a) } else { stands_over(a, b) };
            }
            outer(i, j) || (!outer(j, i) && (column_before(a, b) || (!column_before(b, a) && reads_before(a, b))))
        })
    };
    let mut order = in_order_by(true);
    // A page that draws a list in narrow columns, one after the other, is not read across them: where
    // going from left to right means going aside many times as often as its program did, the order of
    // drawing stays. Numbered or not, that is told from where its text stands.
    let asides = |order: &[usize]| {
        let level = |i: &usize| whole.get(*i).map_or([0.0; 2], |p| [p.rect[0], p.rect[2]]);
        order.windows(2).filter(|w| matches!(w, [a, b] if overlap(level(a), level(b)) <= 0.0)).count()
    };
    let drawn: Vec<usize> = (0..whole.len()).collect();
    let then = asides(&drawn);
    if order != drawn && then * 4 < whole.len() {
        let numbered = ids.iter().any(Option::is_some);
        let now = if numbered { asides(&in_order_by(false)) } else { asides(&order) };
        if now > then * 4 && now > then + whole.len() / 4 {
            order = drawn;
        }
    }
    // The pieces of one numbered paragraph go by their rows, not by when each was drawn.
    let by_rows = |chain: &Vec<usize>| {
        let rows: Vec<Vec<usize>> = chain.iter().filter_map(|i| blocks.get(*i)).flat_map(|b| b.rows.clone()).collect();
        let id = |i: &usize| blocks.get(*i).and_then(|b| b.id);
        chain.first().and_then(id).filter(|_| chain.iter().all(|i| id(i) == chain.first().and_then(id))).and_then(|_| top_down(&rows, lines))
    };
    let turned: HashMap<usize, Vec<Vec<usize>>> = chains.iter().filter_map(|chain| Some((*chain.first()?, by_rows(chain)?))).collect();
    let order: Vec<usize> = order.into_iter().filter_map(|c| chains.get(c)).flatten().copied().collect();
    let in_order = order.iter().enumerate().all(|(i, block)| i == *block) && chains.len() == blocks.len();
    if in_order && turned.is_empty() {
        return None;
    }
    let together: HashMap<usize, usize> = chains.iter().enumerate().flat_map(|(c, chain)| chain.iter().map(move |b| (*b, c))).collect();
    // Whether the first row of `b` may go on in the column of running text that `a` ends in.
    let one_column = |a: usize, b: usize| {
        let (Some(a), Some(b)) = (pieces.get(a), pieces.get(b)) else { return false };
        let side = |p: &Piece, c: &Columns| (p.rect[2] <= c.edge, p.rect[0] >= c.edge - 1.0);
        let level = a
            .rows
            .last()
            .zip(b.rows.first())
            .is_some_and(|(last, first)| last.running && last.width() > last.size * PROSE && (first.left - last.left).abs() < last.size * 3.0);
        // A row that fills less than half of its column is a label in a chart's key.
        let fills = |c: &Columns| {
            let width = if a.rect[2] <= c.edge { c.edge - c.sides[0] } else { c.sides[1] - c.edge };
            a.rows.last().is_some_and(|last| last.width() > width * 0.5)
        };
        level && columns.iter().any(|c| inside(a, c) && inside(b, c) && side(a, c) == side(b, c) && side(a, c) != (false, false) && fills(c))
    };
    // Each paragraph, or the pieces that may be one: its first block, whether its rows are in another
    // order now, and the rows of each piece.
    let mut parts: Vec<(usize, bool, Vec<(&Vec<Vec<usize>>, Joint)>)> = Vec::new();
    let mut last: Option<usize> = None;
    for &at in &order {
        let Some(block) = blocks.get(at) else { continue };
        let joint = match last {
            Some(last) if together.get(&last) == together.get(&at) => Joint::Ask,
            // Two rows of one column with text of another drawn between them were never compared.
            Some(last) if at != last + 1 && one_column(last, at) => Joint::Ask,
            _ => Joint::Apart,
        };
        // All the rows of a turned paragraph come with its first piece.
        let first = together.get(&at).and_then(|c| chains.get(*c)).and_then(|chain| chain.first());
        let rows = match first.and_then(|first| turned.get(first)) {
            Some(rows) if first == Some(&at) => rows,
            Some(_) => continue,
            None => &block.rows,
        };
        last = Some(at);
        if joint == Joint::Apart || parts.is_empty() {
            parts.push((at, first.is_some_and(|first| turned.contains_key(first)), Vec::new()));
        }
        if let Some((_, _, part)) = parts.last_mut() {
            part.push((rows, joint));
        }
    }
    let anew = |rows: Vec<(&Vec<Vec<usize>>, Joint)>| {
        let of = |(rows, joint): (&Vec<Vec<usize>>, Joint)| {
            rows.iter().enumerate().map(|(i, row)| (row.clone(), if i == 0 { joint } else { Joint::Same })).collect::<Vec<_>>()
        };
        Part::Rows(rows.into_iter().flat_map(of).collect())
    };
    Some(parts.into_iter().map(|(at, turned, rows)| if rows.len() == 1 && !turned { Part::Whole(at) } else { anew(rows) }).collect())
}

fn piece(block: &TextBlock, lines: &[TextLine]) -> Piece {
    let upright =
        !block.invisible && block.lines.iter().filter_map(|i| lines.get(*i)).all(TextLine::upright) && block.rect.iter().all(|v| v.is_finite());
    let rightward = upright && !crate::bidi::rtl_base(&block.editor_text);
    let rows = if rightward { block.rows.iter().filter_map(|row| Row::of(row, lines)).collect() } else { Vec::new() };
    Piece { rect: block.rect, size: block.size, rows, rightward, upright }
}

/// The rows of a numbered paragraph from the top, when they are not in that order: its program drew
/// them from the bottom, and no rewrite has set them since.
fn top_down(rows: &[Vec<usize>], lines: &[TextLine]) -> Option<Vec<Vec<usize>>> {
    let height =
        |row: &Vec<usize>| row.first().and_then(|i| lines.get(*i)).filter(|l| l.upright() && l.scope.is_none()).map(|l| (l.frame_origin().1, l.size));
    let heights: Vec<(f64, f64)> = rows.iter().map(height).collect::<Option<_>>()?;
    if !heights.windows(2).any(|w| w[1].0 > w[0].0 + w[0].1 * 0.5) {
        return None;
    }
    // One that goes on at the top of the next column is in order.
    let sides: Vec<[f64; 2]> = rows.iter().filter_map(|row| super::row_rect(row, lines)).map(|r| [r[0], r[2]]).collect();
    let widest = sides.iter().copied().max_by(|a, b| (a[1] - a[0]).total_cmp(&(b[1] - b[0])))?;
    if sides.iter().any(|s| overlap(*s, widest) <= 0.0) {
        return None;
    }
    let mut order: Vec<usize> = (0..rows.len()).collect();
    order.sort_by(|a, b| heights.get(*b).map_or(0.0, |h| h.0).total_cmp(&heights.get(*a).map_or(0.0, |h| h.0)));
    Some(order.into_iter().filter_map(|i| rows.get(i).cloned()).collect())
}

/// The indexes of `blocks` in groups, each group the pieces of one paragraph from the top: those of
/// one number, and those that go on in each other though other text was drawn between them.
fn chains(blocks: &[TextBlock], pieces: &[Piece], lines: &[TextLine]) -> Vec<Vec<usize>> {
    let mut next: Vec<Option<usize>> = vec![None; blocks.len()];
    let mut led: Vec<bool> = vec![false; blocks.len()];
    let mut link = |a: usize, b: usize| {
        if let (Some(next @ None), Some(led @ false)) = (next.get_mut(a), led.get_mut(b)) {
            (*next, *led) = (Some(b), true);
        }
    };
    let mut numbered: HashMap<u64, usize> = HashMap::new();
    for (i, block) in blocks.iter().enumerate() {
        if let Some(id) = block.id
            && let Some(previous) = numbered.insert(id & !ADOPTED, i)
        {
            link(previous, i);
        }
    }
    for (a, upper) in blocks.iter().enumerate().filter(|(_, b)| b.id.is_none()) {
        if let Some(b) = goes_on_in(a, upper, blocks, pieces, lines) {
            link(a, b);
        }
    }
    let mut out = Vec::new();
    for start in (0..blocks.len()).filter(|i| !led.get(*i).copied().unwrap_or(false)) {
        let mut chain = vec![start];
        while let Some(n) = chain.last().and_then(|i| next.get(*i)).copied().flatten() {
            chain.push(n);
        }
        out.push(chain);
    }
    out
}

/// The block that is the rest of `upper` (block `a`), with other text drawn between the two: the
/// next text below it, at the step its rows have, from the same left edge and in the same font,
/// under a last row that ended because the next word did not fit.
fn goes_on_in(a: usize, upper: &TextBlock, blocks: &[TextBlock], pieces: &[Piece], lines: &[TextLine]) -> Option<usize> {
    let above = pieces.get(a)?;
    let last = above.rows.last().filter(|_| above.rows.len() == upper.rows.len())?;
    if last.width() < last.size * PROSE || !last.running {
        return None;
    }
    let down = |p: &Piece| p.rows.first().map(|r| last.baseline - r.baseline).filter(|d| *d > last.size * 0.5);
    let below = |p: &Piece| p.rows.first().is_some_and(|r| overlap([r.left, r.right], [last.left, last.right]) > 0.0);
    let (b, step) =
        pieces.iter().enumerate().filter(|(i, p)| *i != a && below(p)).filter_map(|(i, p)| Some((i, down(p)?))).min_by(|x, y| x.1.total_cmp(&y.1))?;
    let (lower, rest) = (blocks.get(b)?, pieces.get(b)?);
    let first = rest.rows.first()?;
    // Drawn one after the other, they were compared already.
    if b == a + 1 || lower.id.is_some() || lower.base_font != upper.base_font || (lower.size - upper.size).abs() > 0.01 {
        return None;
    }
    let steps = above.rows.windows(2).chain(rest.rows.windows(2)).map(|w| w[0].baseline - w[1].baseline);
    let agrees = match steps.clone().next() {
        Some(_) => steps.into_iter().all(|s| (s - step).abs() < 0.5),
        // Single rows only when the page draws them from the bottom up: those of a table come down it.
        None => b < a && step < last.size * ROW_STEP && last.width() > last.size * COLUMN,
    };
    // The edge the paragraph starts at: its rows', or for a lone indented first row the next one's.
    let edge = if above.rows.len() > 1 { above.rows.iter().map(|r| r.left).fold(f64::INFINITY, f64::min) } else { first.left };
    let indent = last.left - edge;
    let level = (first.left - edge).abs() < 1.0 && (indent.abs() < 1.0 || (above.rows.len() == 1 && indent > 0.0 && indent < last.size * 3.0));
    // Where the column ends: as far as the paragraph's own rows reach, or with only one above the
    // joint the rows near it from the same left edge.
    let own = above.rows.iter().chain(&rest.rows).map(|r| r.right).fold(f64::NEG_INFINITY, f64::max);
    let near = |l: &&TextLine| l.upright() && (l.rect[0] - edge).abs() < 1.0 && (l.frame_origin().1 - last.baseline).abs() < last.size * 12.0;
    let right = if above.rows.len() > 1 { own } else { lines.iter().filter(near).map(|l| l.rect[2]).fold(own, f64::max) };
    (agrees && level && last.wraps_into(first, right)).then_some(b)
}

/// Which of `whole` the page draws as one column: each right under the one drawn before it, from the
/// same left edge. Each gets the number of the first of its column. A column of single rows is that of
/// a table or a scale, whose rows are read across, and counts as none.
fn stacks(whole: &[Piece]) -> Vec<usize> {
    let under = |a: &Piece, b: &Piece| a.rightward && b.rightward && (a.rect[0] - b.rect[0]).abs() < a.size.max(b.size) * 3.0 && stands_over(a, b);
    let mut out: Vec<usize> = Vec::with_capacity(whole.len());
    let mut at = 0;
    for column in whole.chunk_by(under) {
        let rows: usize = column.iter().map(|p| p.rows.len()).sum();
        let one = rows >= column.len() * 2;
        out.extend((0..column.len()).map(|i| if one { at } else { at + i }));
        at += column.len();
    }
    out
}

/// The numbers below `stacks.len()` so that none comes after one it is read `before`, otherwise in
/// their own order: each is preceded by those that must come first and were not there yet, so what is
/// drawn late (the links in a table's cells) goes right before what follows it. Where boxes overlap so
/// that each waits for another, the one asked for first waits for the rest.
///
/// Those of one stack (`stacks` gives the first number of each one's) move together, unless another
/// is read after one of them and before the next.
fn sorted(mut stacks: Vec<usize>, before: impl Fn(usize, usize) -> bool) -> Vec<usize> {
    let count = stacks.len();
    // Most pages are in order.
    let wrong = (0..count).any(|i| (i + 1..count).any(|j| before(j, i) && !before(i, j)));
    if !wrong {
        return (0..count).collect();
    }
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    for i in 0..count {
        for j in i + 1..count {
            match (before(i, j), before(j, i)) {
                (true, false) => pairs.push((i, j)),
                (false, true) => pairs.push((j, i)),
                _ => {}
            }
        }
    }
    let needs = loop {
        let of = |i: usize| stacks.get(i).copied().unwrap_or(i);
        let mut needs: Vec<Vec<usize>> = vec![Vec::new(); count];
        for (first, second) in pairs.iter().map(|(a, b)| (of(*a), of(*b))).filter(|(a, b)| a != b) {
            if let Some(needs) = needs.get_mut(second) {
                needs.push(first);
            }
        }
        for needs in &mut needs {
            needs.sort_unstable();
            needs.dedup();
        }
        let waits = |a: usize, b: usize| needs.get(a).is_some_and(|n| n.binary_search(&b).is_ok());
        let torn: BTreeSet<usize> =
            needs.iter().enumerate().flat_map(|(a, n)| n.iter().map(move |b| (a, *b))).filter(|(a, b)| waits(*b, *a)).map(|(a, _)| a).collect();
        let mut parted = false;
        for (i, stack) in stacks.iter_mut().enumerate().filter(|(_, stack)| torn.contains(*stack)) {
            parted |= *stack != i;
            *stack = i;
        }
        if !parted {
            break needs;
        }
    };
    let mut out = Vec::with_capacity(count);
    let mut seen = vec![false; count];
    for start in (0..count).filter(|i| stacks.get(*i) == Some(i)) {
        // What is under way, each with what it waits for and has not been looked at.
        let mut open: Vec<(usize, Option<std::slice::Iter<usize>>)> = vec![(start, None)];
        while let Some((at, waits)) = open.pop() {
            if waits.is_none() && std::mem::replace(seen.get_mut(at).unwrap_or(&mut true), true) {
                continue;
            }
            let Some(mut waits) = waits.or_else(|| needs.get(at).map(|n| n.iter())) else { continue };
            match waits.next() {
                Some(need) => open.extend([(at, Some(waits)), (*need, None)]),
                None => out.extend((at..count).take_while(|i| stacks.get(*i) == Some(&at))),
            }
        }
    }
    out
}
