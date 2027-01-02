//! The cells of a page's tables (Dokuman): the boxes that the thin lines of the page's own content
//! make. A PDF has no tables, only lines and text; an editor that lets the text of a cell join the
//! text of another cell, or of the heading over the table, takes the table apart. So the page says
//! where its cells are ([`table_cells`]), and the editor keeps a cell's text in its cell.
//!
//! A line is a painted path no thicker than [`THIN`] and at least [`LONG`] long, level or upright.
//! Lines that touch are one table. Its cells are the boxes between the places its lines stand at;
//! two boxes with no line between them are one cell (a cell that spans columns or rows). A table
//! that goes on from the page before has no line at its top: its first row is open there, and
//! still a row. What has no line at its left or right is outside the table.

use std::collections::BTreeMap;

use super::push::page_paths;
use super::{Document, EditError};

/// A path no thicker than this (points) is a line.
const THIN: f64 = 2.5;
/// ... when it is at least this long.
const LONG: f64 = 8.0;
/// Lines no farther apart than this meet, and stand at one place.
const MEET: f64 = 1.5;
/// A box narrower or lower than this is the gap of a double line, not a cell.
const SMALL: f64 = 4.0;
/// The part of a cell's side a line must cover to close it.
const CLOSED: f64 = 0.6;

/// A level or upright line: where it stands, and where it starts and ends along its run.
#[derive(Clone, Copy, Debug)]
struct Line {
    at: f64,
    from: f64,
    to: f64,
}

/// The cells of the tables `page` (0-based) draws with lines, each as its box in user space. Empty
/// where the page has no such table.
pub fn table_cells(doc: &Document, page: usize) -> Result<Vec<[f64; 4]>, EditError> {
    let (mut level, mut upright) = (Vec::new(), Vec::new());
    for path in page_paths(doc, page)?.iter().filter(|p| p.painted && !p.rule) {
        let [x0, y0, x1, y1] = path.rect;
        let (wide, high) = (x1 - x0, y1 - y0);
        if high <= THIN && wide >= LONG {
            level.push(Line { at: (y0 + y1) / 2.0, from: x0, to: x1 });
        } else if wide <= THIN && high >= LONG {
            upright.push(Line { at: (x0 + x1) / 2.0, from: y0, to: y1 });
        }
    }
    Ok(cells_of(&joined(level), &joined(upright)))
}

/// The cell of `cells` that the paragraph with the box `rect` stands in: the one its middle is in.
pub(super) fn cell_of(cells: &[[f64; 4]], rect: [f64; 4]) -> Option<usize> {
    let (x, y) = ((rect[0] + rect[2]) / 2.0, (rect[1] + rect[3]) / 2.0);
    cells.iter().position(|c| c[0] <= x && x <= c[2] && c[1] <= y && y <= c[3])
}

/// How far up what lies under a paragraph in a table's cell may go when the paragraph gets lower:
/// a table's row is as high as its fullest cell, and never lower than one row of text. `rect` is
/// the paragraph as it was and `row` the height of one of its rows; it loses `lost` of its height
/// (all of it, when it was emptied). `others` are the page's other paragraphs. `None` for a
/// paragraph that stands in no cell of `cells`.
pub(super) fn row_rise(cells: &[[f64; 4]], rect: [f64; 4], row: f64, lost: f64, others: impl Iterator<Item = [f64; 4]>) -> Option<f64> {
    let holds = |c: &&[f64; 4], r: [f64; 4]| {
        let (x, y) = ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
        c[0] <= x && x <= c[2] && c[1] <= y && y <= c[3]
    };
    let cell = cells.iter().find(|c| holds(c, rect))?;
    // The other cells of its row: at its height, elsewhere across the page.
    let beside = |c: &&[f64; 4]| (c[1] - cell[1]).abs() <= MEET && (c[3] - cell[3]).abs() <= MEET && (c[0] - cell[0]).abs() > MEET;
    let mates: Vec<&[f64; 4]> = cells.iter().filter(beside).collect();
    let lowest = others.filter(|r| mates.iter().any(|c| holds(c, *r))).map(|r| r[1]).fold(f64::INFINITY, f64::min);
    let after = (rect[1] + lost).min(rect[3] - row).max(rect[1]);
    Some((after.min(lowest) - rect[1].min(lowest)).max(0.0))
}

/// How far down what lies under a paragraph in a table's cell has to go when the paragraph gets
/// `grown` higher (`rect` is the paragraph as it was): only as far as it comes to reach under the
/// text of the other cells of its row, which is as high as its fullest cell (Enter in a one-row
/// cell beside a cell of two rows made the whole row a row higher; in Google Docs it stays).
/// `others` are the page's other paragraphs. `None` for a paragraph that stands in no cell of
/// `cells`, and for one with another paragraph of its own cell under it, which has to go down by
/// all of it.
pub(super) fn row_fall(cells: &[[f64; 4]], rect: [f64; 4], grown: f64, others: impl Iterator<Item = [f64; 4]>) -> Option<f64> {
    let own = cell_of(cells, rect)?;
    let cell = cells.get(own)?;
    let beside = |c: &[f64; 4]| (c[1] - cell[1]).abs() <= MEET && (c[3] - cell[3]).abs() <= MEET && (c[0] - cell[0]).abs() > MEET;
    let mut lowest = f64::INFINITY;
    for other in others {
        match cell_of(cells, other).and_then(|i| Some((i, cells.get(i)?))) {
            Some((i, _)) if i == own && other[3] <= rect[1] + 1.0 => return None,
            Some((_, c)) if beside(c) => lowest = lowest.min(other[1]),
            _ => {}
        }
    }
    Some((rect[1].min(lowest) - (rect[1] - grown).min(lowest)).max(0.0))
}

/// The pieces of one line as one line: those that stand at one place and touch.
fn joined(mut lines: Vec<Line>) -> Vec<Line> {
    lines.sort_by(|a, b| a.at.total_cmp(&b.at));
    let mut out: Vec<Line> = Vec::new();
    let mut start = 0;
    while start < lines.len() {
        let mut end = start + 1;
        while end < lines.len() && lines[end].at - lines[start].at <= 1.0 {
            end += 1;
        }
        let group = &mut lines[start..end];
        let at = group.iter().map(|l| l.at).sum::<f64>() / group.len() as f64;
        group.sort_by(|a, b| a.from.total_cmp(&b.from));
        let first = out.len();
        for line in group.iter() {
            if out.len() > first && line.from <= out[out.len() - 1].to + MEET {
                let last = out.len() - 1;
                out[last].to = out[last].to.max(line.to);
            } else {
                out.push(Line { at, from: line.from, to: line.to });
            }
        }
        start = end;
    }
    out
}

/// The places in `values`, each the middle of those that are no farther apart than [`MEET`].
fn places(mut values: Vec<f64>) -> Vec<f64> {
    values.sort_by(f64::total_cmp);
    let mut groups: Vec<Vec<f64>> = Vec::new();
    for v in values {
        match groups.last_mut() {
            Some(group) if v - group[group.len() - 1] <= MEET => group.push(v),
            _ => groups.push(vec![v]),
        }
    }
    groups.iter().map(|g| g.iter().sum::<f64>() / g.len() as f64).collect()
}

/// How much of `from..to` the lines standing at `at` cover, from 0 to 1.
fn covered(lines: &[Line], at: f64, from: f64, to: f64) -> f64 {
    let on = lines.iter().filter(|l| (l.at - at).abs() <= MEET);
    let length: f64 = on.map(|l| (l.to.min(to) - l.from.max(from)).max(0.0)).sum();
    if to > from { length / (to - from) } else { 0.0 }
}

fn root(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

/// The cells that the level and upright lines make, table by table.
fn cells_of(level: &[Line], upright: &[Line]) -> Vec<[f64; 4]> {
    let mut parent: Vec<usize> = (0..level.len() + upright.len()).collect();
    for (i, h) in level.iter().enumerate() {
        for (j, v) in upright.iter().enumerate() {
            let touch = h.from - MEET <= v.at && v.at <= h.to + MEET && v.from - MEET <= h.at && h.at <= v.to + MEET;
            if touch {
                let (a, b) = (root(&mut parent, i), root(&mut parent, level.len() + j));
                parent[a] = b;
            }
        }
    }
    let mut tables: BTreeMap<usize, (Vec<Line>, Vec<Line>)> = BTreeMap::new();
    for i in 0..parent.len() {
        let table = tables.entry(root(&mut parent, i)).or_default();
        match i.checked_sub(level.len()) {
            None => table.0.push(level[i]),
            Some(j) => table.1.push(upright[j]),
        }
    }
    tables.values().flat_map(|(level, upright)| table(level, upright)).collect()
}

/// The cells of one table: of lines that all touch.
fn table(level: &[Line], upright: &[Line]) -> Vec<[f64; 4]> {
    if upright.len() < 2 || level.is_empty() {
        return Vec::new();
    }
    let xs = places(upright.iter().map(|v| v.at).collect());
    // Where the upright lines end is an edge of the table too, with a level line there or not.
    let ends = [upright.iter().map(|v| v.from).fold(f64::INFINITY, f64::min), upright.iter().map(|v| v.to).fold(f64::NEG_INFINITY, f64::max)];
    let ys = places(level.iter().map(|h| h.at).chain(ends).collect());
    if xs.len() < 2 || ys.len() < 2 {
        return Vec::new();
    }
    let (rows, cols) = (ys.len() - 1, xs.len() - 1);
    // The line at the left of box (r, c), and the line under it (y up).
    let wall = |r: usize, c: usize| covered(upright, xs[c], ys[r], ys[r + 1]) >= CLOSED;
    let floor = |r: usize, c: usize| covered(level, ys[r], xs[c], xs[c + 1]) >= CLOSED;
    let mut parent: Vec<usize> = (0..rows * cols).collect();
    for r in 0..rows {
        for c in 0..cols {
            let here = r * cols + c;
            if c + 1 < cols && !wall(r, c + 1) {
                let (a, b) = (root(&mut parent, here), root(&mut parent, here + 1));
                parent[a] = b;
            }
            if r + 1 < rows && !floor(r + 1, c) {
                let (a, b) = (root(&mut parent, here), root(&mut parent, here + cols));
                parent[a] = b;
            }
        }
    }
    // Each cell: its first and last row and column, and how many boxes it is made of.
    let mut spans: BTreeMap<usize, [usize; 5]> = BTreeMap::new();
    for i in 0..rows * cols {
        let (r, c) = (i / cols, i % cols);
        let span = spans.entry(root(&mut parent, i)).or_insert([r, r, c, c, 0]);
        *span = [span[0].min(r), span[1].max(r), span[2].min(c), span[3].max(c), span[4] + 1];
    }
    let cells: Vec<[f64; 4]> = spans
        .values()
        .filter(|[r0, r1, c0, c1, count]| *count == (r1 - r0 + 1) * (c1 - c0 + 1))
        .filter(|[r0, r1, c0, c1, _]| (*r0..=*r1).all(|r| wall(r, *c0) && wall(r, c1 + 1)))
        .map(|[r0, r1, c0, c1, _]| [xs[*c0], ys[*r0], xs[c1 + 1], ys[r1 + 1]])
        .filter(|rect| rect[2] - rect[0] >= SMALL && rect[3] - rect[1] >= SMALL)
        .collect();
    if cells.len() >= 2 { cells } else { Vec::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(at: f64, from: f64, to: f64) -> Line {
        Line { at, from, to }
    }

    /// A grid of two rows and two columns, its lines drawn in pieces as a browser draws them.
    fn grid() -> (Vec<Line>, Vec<Line>) {
        let level = vec![line(100.0, 10.0, 60.0), line(100.0, 60.0, 110.0), line(80.0, 10.0, 110.0), line(60.0, 10.0, 110.0)];
        let upright = vec![line(10.0, 60.0, 80.0), line(10.0, 80.0, 100.0), line(60.0, 60.0, 100.0), line(110.0, 60.0, 100.0)];
        (level, upright)
    }

    #[test]
    fn a_ruled_grid_gives_its_cells() {
        let (level, upright) = grid();
        let mut cells = cells_of(&joined(level), &joined(upright));
        cells.sort_by(|a, b| (a[1], a[0]).partial_cmp(&(b[1], b[0])).unwrap());
        assert_eq!(cells, vec![[10.0, 60.0, 60.0, 80.0], [60.0, 60.0, 110.0, 80.0], [10.0, 80.0, 60.0, 100.0], [60.0, 80.0, 110.0, 100.0]]);
    }

    #[test]
    fn boxes_with_no_line_between_them_are_one_cell() {
        let (level, mut upright) = grid();
        // The middle line stops under the upper row: that row is one cell across both columns.
        upright[2] = line(60.0, 60.0, 80.0);
        let cells = cells_of(&joined(level), &joined(upright));
        assert_eq!(cells.len(), 3);
        assert!(cells.contains(&[10.0, 80.0, 110.0, 100.0]));
    }

    #[test]
    fn a_table_going_on_from_the_page_before_has_an_open_first_row() {
        let (mut level, upright) = grid();
        level.retain(|l| l.at != 100.0);
        let cells = cells_of(&joined(level), &joined(upright));
        assert_eq!(cells.len(), 4);
        assert!(cells.contains(&[10.0, 80.0, 60.0, 100.0]));
    }

    #[test]
    fn a_row_gets_lower_only_as_far_as_its_fullest_cell_allows() {
        let (level, upright) = grid();
        let cells = cells_of(&joined(level), &joined(upright));
        // The upper left cell's paragraph of two rows, and a neighbour of one row or of three.
        let mine = [12.0, 82.0, 58.0, 98.0];
        let short = [62.0, 90.0, 108.0, 98.0];
        let long = [62.0, 82.0, 108.0, 98.0];
        // Emptied beside a shorter cell: the row keeps the height of one row of text.
        assert_eq!(row_rise(&cells, mine, 8.0, 16.0, [short].into_iter()), Some(8.0));
        // Beside a cell as full as it was, nothing moves; a row lost beside a shorter one moves up a row.
        assert_eq!(row_rise(&cells, mine, 8.0, 16.0, [long].into_iter()), Some(0.0));
        assert_eq!(row_rise(&cells, mine, 8.0, 8.0, [short].into_iter()), Some(8.0));
        // A paragraph of one row that is emptied leaves its row as high as it was.
        assert_eq!(row_rise(&cells, short, 8.0, 8.0, std::iter::empty()), Some(0.0));
        // Outside the table the rule says nothing.
        assert_eq!(row_rise(&cells, [12.0, 20.0, 58.0, 36.0], 8.0, 8.0, std::iter::empty()), None);
    }

    #[test]
    fn a_row_gets_higher_only_when_its_fullest_cell_does() {
        let (level, upright) = grid();
        let cells = cells_of(&joined(level), &joined(upright));
        // The upper left cell's paragraph of one row, beside a cell of two rows.
        let mine = [12.0, 90.0, 58.0, 98.0];
        let long = [62.0, 82.0, 108.0, 98.0];
        // One more row still ends where the other cell's text does: nothing moves.
        assert_eq!(row_fall(&cells, mine, 8.0, [long].into_iter()), Some(0.0));
        // Two more rows end a row under it: the row gets that much higher.
        assert_eq!(row_fall(&cells, mine, 16.0, [long].into_iter()), Some(8.0));
        // Alone in its row it takes all of it; outside the table the rule says nothing.
        assert_eq!(row_fall(&cells, mine, 8.0, std::iter::empty()), Some(8.0));
        assert_eq!(row_fall(&cells, [12.0, 20.0, 58.0, 36.0], 8.0, std::iter::empty()), None);
        // Another paragraph of the same cell under it must go down by all of it.
        let under = [12.0, 82.0, 58.0, 89.0];
        assert_eq!(row_fall(&cells, mine, 8.0, [under, long].into_iter()), None);
    }

    #[test]
    fn lines_that_close_nothing_are_no_table() {
        // An underline, and a bar beside a quotation: they do not touch.
        assert!(cells_of(&[line(50.0, 10.0, 200.0)], &[line(5.0, 100.0, 180.0)]).is_empty());
        // A frame around one paragraph is one box, not a table.
        let level = vec![line(100.0, 10.0, 110.0), line(60.0, 10.0, 110.0)];
        let upright = vec![line(10.0, 60.0, 100.0), line(110.0, 60.0, 100.0)];
        assert!(cells_of(&level, &upright).is_empty());
    }
}
