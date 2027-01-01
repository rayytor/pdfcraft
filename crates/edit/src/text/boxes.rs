//! The box around a paragraph grows with it (Dokuman). When an edit moves what lies
//! under a paragraph ([`super::push`]), what the page draws around that paragraph (a filled panel,
//! a stroked frame, four lines, the rules of a table's cell, a clip that gives a page-wide fill its
//! shape) is *bent*: its points under the paragraph go down with what lies there, and its points
//! above stay. Only the straight lines between the two get longer. A paragraph that loses rows leaves
//! a panel or a frame drawn in one piece at the size it has; lines drawn one by one follow it back up
//! ([`uprights`]), as the rule under it does.
//!
//! What may be bent: a path of the page's own content made of straight lines only, of which every
//! line that runs past the paragraph's bottom is upright. It must be
//! - a *container*: it has such a line on either side of the paragraph, and reaches up to the
//!   paragraph's top; or
//! - a *rule*: no wider than [`THIN`], its lower end on something straight that moves (a table's
//!   rule, the next row's piece of the same line) or on another bent path; or
//! - a *neighbour*: a wider shape beside the paragraph's box that ends where that box ends (the
//!   shade or the frame of another cell of the row).
//!
//! What is left as it was: a path with a curve in it, the background of the page, a box that holds
//! the page's number, and a box that holds a picture or a drawing that stays. When the lower edge
//! would leave the page, or cover something that stays, or pass the edge of a box around it that
//! is not bent, nothing is bent at all.

use std::collections::{BTreeMap, BTreeSet};

use pdfcraft_content::{Matrix, Op};
use pdfcraft_cos::Object;

use super::push::{PagePath, Thing};

/// A bar no wider than this (points) is a line.
pub(super) const THIN: f64 = 3.0;
/// Edges no farther apart than this (points) meet.
const MEET: f64 = 1.5;
/// A line whose ends are no farther apart than this across is upright.
const UPRIGHT: f64 = 0.05;
/// A shape this much of the page's width and height is its background.
const BACKGROUND: f64 = 0.9;
/// What is no higher than this many rows belongs to a row of text (a checkbox, a shade behind a
/// word), not to a figure.
const ROW_HIGH: f64 = 1.5;

/// The part of a paragraph's width that may run over the right side of its box.
const HANGS_OVER: f64 = 0.25;

/// How the boxes around an edited paragraph change.
#[derive(Clone, Debug, Default)]
pub(super) struct Bends {
    /// Points at or under this height move, those above stay.
    pub(super) cut: f64,
    /// How far down the lower part of each bent path goes, by its index in the page's paths.
    pub(super) paths: BTreeMap<usize, f64>,
    /// The edited paragraph, for the clips it stands in.
    pub(super) text: Option<Edited>,
}

/// The edited paragraph as the clips around it need it.
#[derive(Clone, Debug)]
pub(super) struct Edited {
    /// The box of its text before the edit.
    pub(super) rect: [f64; 4],
    /// The operators that show it, where it is not rewritten yet.
    pub(super) ops: BTreeSet<usize>,
    /// How much lower it reaches after the edit.
    pub(super) down: f64,
    /// The height of one of its rows.
    pub(super) row: f64,
}

/// `rect` after its edges at or under `cut` went `down`.
pub(super) fn bent(rect: [f64; 4], cut: f64, down: f64) -> [f64; 4] {
    let at = |y: f64| if y <= cut { y - down } else { y };
    [rect[0], at(rect[1]), rect[2], at(rect[3])]
}

/// The operands of path operator `op` after its points at or under `cut` went `down` (user space).
pub(super) fn bent_operands(op: &Op, ctm: &Matrix, cut: f64, down: f64) -> Option<Vec<Object>> {
    let inverse = ctm.invert()?;
    let moved = |x: f64, y: f64| {
        let (px, py) = ctm.apply(x, y);
        if py <= cut { inverse.apply(px, py - down) } else { (x, y) }
    };
    let nums: Vec<f64> = match op.op.as_slice() {
        b"re" => {
            let [x, y, w, h] = op.nums::<4>()?;
            // Corner by corner, so that a rectangle keeps the direction it is drawn in.
            let ((x0, y0), (x1, y1)) = (moved(x, y), moved(x + w, y + h));
            vec![x0, y0, x1 - x0, y1 - y0]
        }
        b"m" | b"l" => {
            let [x, y] = op.nums::<2>()?;
            let (x, y) = moved(x, y);
            vec![x, y]
        }
        _ => Vec::new(),
    };
    nums.iter().all(|v| v.is_finite()).then(|| nums.into_iter().map(Object::Real).collect())
}

/// A picture or a drawing that shows on the page.
pub(super) struct Other {
    pub(super) thing: Thing,
    pub(super) rect: [f64; 4],
}

impl Other {
    /// The path it is, if it is one.
    fn path(&self) -> Option<usize> {
        if let Thing::Path(i) = self.thing { Some(i) } else { None }
    }
}

/// A path that could be bent.
#[derive(Clone, Debug)]
struct Shape {
    path: usize,
    /// The box of its points at or under the cut.
    low: [f64; 4],
    rect: [f64; 4],
    /// For a container, where its nearest upright lines left and right of the paragraph are.
    sides: Option<[f64; 2]>,
}

impl Shape {
    /// The box a container is around the paragraph.
    fn around(&self) -> Option<[f64; 4]> {
        self.sides.map(|[l, r]| [l, self.low[1], r, self.rect[3]])
    }

    fn edge(&self) -> [f64; 4] {
        [self.low[0], self.low[1], self.low[2], self.low[1]]
    }
}

/// The paths of a page that could be bent for an edit of one paragraph.
pub(super) struct Candidates {
    shapes: Vec<Shape>,
    /// The paragraph's own cell: from the nearest upright line left of it to the nearest right of
    /// it, and from the height where the box ends to where it starts.
    pub(super) cell: Option<[f64; 4]>,
    /// For each path, whether it has straight lines only.
    straight: Vec<bool>,
    row: f64,
    cut: f64,
}

/// What [`Candidates::find`] is told about the page.
pub(super) struct Page<'a> {
    pub(super) ops: &'a [Op],
    pub(super) ctms: &'a [Matrix],
    pub(super) paths: &'a [PagePath],
    pub(super) crop: [f64; 4],
    /// Whether an operator is of the page's own content.
    pub(super) own: &'a dyn Fn(&usize) -> bool,
}

fn meet(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] <= b[2] + MEET && b[0] <= a[2] + MEET && a[1] <= b[3] + MEET && b[1] <= a[3] + MEET
}

impl Candidates {
    /// The paths of `page` that could be bent around a paragraph whose text is in `text`, with
    /// rows `row` high. `cut` is the height under which everything moves; `fixed` are the boxes of
    /// the page's number and footers.
    pub(super) fn find(page: &Page, text: [f64; 4], row: f64, cut: f64, fixed: &[[f64; 4]]) -> Self {
        let [x0, y0, x1, y1] = page.crop;
        let straight: Vec<bool> = page
            .paths
            .iter()
            .map(|p| p.ops.iter().all(|i| page.ops.get(*i).is_some_and(|o| matches!(o.op.as_slice(), b"m" | b"l" | b"re" | b"h"))))
            .collect();
        let (shows, shaping) = visible(page);
        let near = row * 0.25;
        // One row that grows runs on to the page's margin, over the side of a narrower box: it
        // still stands in that box.
        let hanging = text[2] - (text[2] - text[0]) * HANGS_OVER;
        let mut shapes = Vec::new();
        for (i, p) in page.paths.iter().enumerate() {
            let r = p.rect;
            let background = r[2] - r[0] >= (x1 - x0) * BACKGROUND && r[3] - r[1] >= (y1 - y0) * BACKGROUND;
            let drawn = p.painted || shaping.contains(&i);
            // Its lower edge is out of sight where a clip cuts it off.
            let seen = shows[i][1] <= r[1] + 1.0;
            if p.rule || background || !drawn || !seen || !straight[i] || r[3] <= cut || r[1] > cut || !p.ops.iter().all(page.own) {
                continue;
            }
            let Some((low, lines)) = crossings(page, p, cut, row) else { continue };
            let left = lines.iter().copied().filter(|x| *x <= text[0] + near).reduce(f64::max);
            let past = |from: f64| lines.iter().copied().filter(|x| *x >= from).reduce(f64::min);
            let right = past(text[2] - near).or_else(|| past(hanging));
            let sides = left.zip(right).map(|(l, r)| [l, r]).filter(|_| r[3] >= text[3] - row * 0.5);
            let holds_fixed = |[l, r]: [f64; 2]| fixed.iter().any(|f| f[0] < r && f[2] > l && f[3] > low[1] && f[1] < cut);
            if sides.is_some_and(holds_fixed) {
                continue;
            }
            shapes.push(Shape { path: i, low, rect: r, sides });
        }
        let mut out = Self { shapes, cell: None, straight, row, cut };
        out.cell = out.cell_of(text, near);
        out
    }

    fn cell_of(&self, text: [f64; 4], near: f64) -> Option<[f64; 4]> {
        let upright = |s: &&Shape| s.sides.is_none() && s.rect[2] - s.rect[0] <= THIN;
        let tall = |s: &&Shape| s.rect[3] >= text[3] - self.row * 0.5;
        let left =
            self.shapes.iter().filter(upright).filter(tall).filter(|s| s.rect[2] <= text[0] + near).max_by(|a, b| a.rect[2].total_cmp(&b.rect[2]));
        let right =
            self.shapes.iter().filter(upright).filter(tall).filter(|s| s.rect[0] >= text[2] - near).min_by(|a, b| a.rect[0].total_cmp(&b.rect[0]));
        let ruled = left.zip(right).map(|(l, r)| [l.rect[2], l.low[1].max(r.low[1]), r.rect[0], l.rect[3].min(r.rect[3])]);
        let boxes = self.shapes.iter().filter_map(Shape::around).chain(ruled);
        boxes.reduce(|a, b| [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])])
    }

    /// Takes out the boxes that hold a drawing or a picture of `others` which runs past the
    /// paragraph's bottom and is not bent itself: a figure's frame, a logo's.
    pub(super) fn leave_figures(&mut self, others: &[Other]) {
        loop {
            let bent: BTreeSet<usize> = self.shapes.iter().map(|s| s.path).collect();
            let figure = |o: &Other| {
                let r = o.rect;
                let crosses = r[3] > self.cut && r[1] < self.cut - self.row * 0.5;
                crosses && r[3] - r[1] > self.row * ROW_HIGH && o.path().is_none_or(|p| !bent.contains(&p))
            };
            let figures: Vec<[f64; 4]> = others.iter().filter(|o| figure(o)).map(|o| o.rect).collect();
            let holds = |b: [f64; 4]| {
                figures.iter().any(|f| {
                    let around = f[0] <= b[0] + MEET && f[1] <= b[1] + MEET && f[2] >= b[2] - MEET && f[3] >= b[3] - MEET;
                    let larger = f[2] - f[0] > b[2] - b[0] + 2.0 * MEET || f[3] - f[1] > b[3] - b[1] + 2.0 * MEET;
                    f[0] < b[2] - MEET && f[2] > b[0] + MEET && !(around && larger)
                })
            };
            let before = self.shapes.len();
            let cell_holds = self.cell.is_some_and(holds);
            self.shapes.retain(|s| match s.around() {
                Some(b) => !holds(b),
                None => !cell_holds,
            });
            if self.shapes.len() == before {
                return;
            }
        }
    }

    /// The lower edges of what could be bent: each path, and the box of its points under the cut.
    pub(super) fn lows(&self) -> impl Iterator<Item = (usize, [f64; 4])> + '_ {
        self.shapes.iter().map(|s| (s.path, s.low))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.shapes.is_empty()
    }

    pub(super) fn drop_all(&mut self) {
        self.shapes.clear();
        self.cell = None;
    }

    /// Keeps what belongs to the paragraph's box or to a drawing that moves: of the paths that are
    /// no containers, those whose lower end stands on a straight path of `moving` or on another
    /// that is kept. `moving` tells how far a path, or the lower edge of one that is bent, goes.
    /// Gives whether any was taken out.
    pub(super) fn keep_attached(&mut self, paths: &[PagePath], moving: &BTreeMap<usize, f64>, lows: &BTreeMap<usize, f64>) -> bool {
        let solid: Vec<[f64; 4]> = moving.keys().filter(|i| paths[**i].painted && self.straight[**i]).map(|i| paths[*i].rect).collect();
        let goes = |s: &Shape| lows.contains_key(&s.path);
        let mut kept: Vec<bool> = self.shapes.iter().map(|s| s.sides.is_some() && goes(s)).collect();
        let ends_with_cell = |s: &Shape| self.cell.is_some_and(|c| (s.low[1] - c[1]).abs() <= MEET);
        loop {
            let next = (0..self.shapes.len()).find(|i| {
                let s = &self.shapes[*i];
                !kept[*i]
                    && goes(s)
                    && s.sides.is_none()
                    && (s.rect[2] - s.rect[0] <= THIN || ends_with_cell(s))
                    && (solid.iter().any(|r| meet(s.edge(), *r)) || self.shapes.iter().zip(&kept).any(|(o, k)| *k && meet(s.edge(), o.low)))
            });
            match next {
                Some(i) => kept[i] = true,
                None => break,
            }
        }
        let before = self.shapes.len();
        let mut keep = kept.into_iter();
        self.shapes.retain(|_| keep.next().unwrap_or(false));
        before != self.shapes.len()
    }

    /// Whether the paths can be bent as `lows` says: every lower edge stays on the page,
    /// covers nothing of `staying` that it did not hold before, holds no drawing of
    /// them that stays behind, and does not pass the edge of a box around it that is not bent.
    pub(super) fn fits(&self, crop: [f64; 4], lows: &BTreeMap<usize, f64>, staying: &[Other], fixed: &[[f64; 4]]) -> bool {
        self.shapes.iter().all(|s| {
            let Some(down) = lows.get(&s.path) else { return true };
            let (old, new) = (s.low[1], s.low[1] - down);
            if new < crop[1] {
                return false;
            }
            let Some(b) = s.around() else { return true };
            let level = |r: &[f64; 4]| r[0] < b[2] - MEET && r[2] > b[0] + MEET;
            let bent = |o: &Other| o.path().is_some_and(|p| lows.contains_key(&p));
            let covered = |r: &[f64; 4]| level(r) && r[3] <= old + MEET && r[3] > new + 0.5;
            let behind = |r: &[f64; 4]| level(r) && r[3] <= self.cut && r[1] >= old - MEET;
            let outer = |r: &[f64; 4]| r[0] <= b[0] + MEET && r[2] >= b[2] - MEET && r[3] > self.cut && r[1] <= old + MEET && new < r[1] - MEET;
            !staying.iter().any(|o| !bent(o) && (covered(&o.rect) || behind(&o.rect) || outer(&o.rect))) && !fixed.iter().any(covered)
        })
    }
}

/// An upright line beside a paragraph, or what shows as one: a wide fill in a clip as narrow as a line
/// (the bar browsers draw beside a quotation).
pub(super) struct Upright {
    pub(super) path: usize,
    /// What shows of it.
    pub(super) rect: [f64; 4],
    /// Whether it stands beside this paragraph alone, from its first row to its last.
    own: bool,
}

/// The upright lines of `page` that run past the lower end of a paragraph that loses rows. The
/// paragraph's text was in `text`; the rest is as in [`Candidates::find`].
pub(super) fn uprights(page: &Page, text: [f64; 4], row: f64, cut: f64, fixed: &[[f64; 4]]) -> Vec<Upright> {
    let (shows, _) = visible(page);
    let of = |s: Shape| {
        let rect = shows[s.path];
        let beside = rect[2] <= text[0] + row * 0.25 && text[0] - rect[2] <= row * 4.0;
        let own = beside && rect[3] <= text[3] + row && rect[1] >= text[1] - row * 1.5;
        (rect[2] - rect[0] <= THIN).then_some(Upright { path: s.path, rect, own })
    };
    Candidates::find(page, text, row, cut, fixed).shapes.into_iter().filter_map(of).collect()
}

/// How far down (up, when negative) the lower end of each of `lines` goes, once the rules `moving` (what
/// shows of each, with how far it goes) have moved and the paragraph has lost `lost` of its height: an end
/// on a rule stays on it, and a bar beside the paragraph alone ends with it.
pub(super) fn follow_up(lines: &[Upright], moving: &[([f64; 4], f64)], lost: f64) -> BTreeMap<usize, f64> {
    let of = |u: &Upright| {
        let end = [u.rect[0], u.rect[1], u.rect[2], u.rect[1]];
        let rule = moving.iter().find(|(r, _)| r[3] - r[1] <= THIN && meet(*r, end)).map(|(_, down)| *down);
        rule.or_else(|| u.own.then_some(-lost)).map(|down| (u.path, down))
    };
    lines.iter().filter_map(of).collect()
}

/// The part of path `p` at or under `cut` as a box, and where across the page the upright lines
/// stand that run past it. `None` when a line that runs past it is not upright, or none does.
fn crossings(page: &Page, p: &PagePath, cut: f64, row: f64) -> Option<([f64; 4], Vec<f64>)> {
    let mut low = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let mut lines = Vec::new();
    let mut ok = true;
    let mut line = |a: (f64, f64), b: (f64, f64)| {
        for (x, y) in [a, b] {
            if y <= cut {
                low = [low[0].min(x), low[1].min(y), low[2].max(x), low[3].max(y)];
            }
        }
        if (a.1 <= cut) != (b.1 <= cut) {
            // What hardly reaches over the cut is a rule right under the text, not its side.
            ok &= (a.0 - b.0).abs() <= UPRIGHT && a.1.max(b.1) > cut + row * 0.25;
            lines.push(a.0);
        }
    };
    let (mut start, mut at): (Option<(f64, f64)>, Option<(f64, f64)>) = (None, None);
    // A shape that is filled or that clips ends where it began, drawn so or not.
    let closed = page.ops.get(p.paint).is_some_and(|o| !o.is("S"));
    for i in &p.ops {
        let (op, ctm) = (page.ops.get(*i)?, page.ctms.get(*i)?);
        let [a, b, c, d, _, _] = ctm.0;
        if ctm.invert().is_none() || !((b == 0.0 && c == 0.0) || (a == 0.0 && d == 0.0)) {
            return None;
        }
        let mut close = |start: Option<(f64, f64)>, at: Option<(f64, f64)>| {
            if let Some((s, a)) = start.zip(at) {
                line(a, s);
            }
        };
        match op.op.as_slice() {
            b"re" => {
                if closed {
                    close(start, at);
                }
                let [x, y, w, h] = op.nums::<4>()?;
                let corners = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)].map(|(x, y)| ctm.apply(x, y));
                (0..4).for_each(|k| line(corners[k], corners[(k + 1) % 4]));
                (start, at) = (None, None);
            }
            b"m" => {
                if closed {
                    close(start, at);
                }
                let [x, y] = op.nums::<2>()?;
                start = Some(ctm.apply(x, y));
                at = start;
            }
            b"l" => {
                let [x, y] = op.nums::<2>()?;
                let to = ctm.apply(x, y);
                line(at?, to);
                at = Some(to);
            }
            b"h" => {
                close(start, at);
                at = start;
            }
            _ => return None,
        }
    }
    if closed && let Some((s, a)) = start.zip(at) {
        line(a, s);
    }
    (ok && !lines.is_empty()).then_some((low, lines))
}

/// For each of `paths`, which `ops` draw, the box of what its clips leave of it.
pub(super) fn shown(ops: &[Op], paths: &[PagePath]) -> Vec<[f64; 4]> {
    visible(&Page { ops, ctms: &[], paths, crop: [0.0; 4], own: &|_| true }).0
}

/// For each path of `page`, the box of what its clips leave of it; and the clipping paths that give
/// a fill larger than they are its shape.
fn visible(page: &Page) -> (Vec<[f64; 4]>, BTreeSet<usize>) {
    let mut shows: Vec<[f64; 4]> = page.paths.iter().map(|p| p.rect).collect();
    let mut shaping = BTreeSet::new();
    let by_paint: BTreeMap<usize, usize> = page.paths.iter().enumerate().map(|(i, p)| (p.paint, i)).collect();
    let (mut active, mut saved): (Vec<usize>, Vec<usize>) = (Vec::new(), Vec::new());
    for (index, op) in page.ops.iter().enumerate() {
        match op.op.as_slice() {
            b"q" => saved.push(active.len()),
            b"Q" => active.truncate(saved.pop().unwrap_or(active.len())),
            b"sh" => shaping.extend(active.last()),
            _ => {
                let Some(i) = by_paint.get(&index) else { continue };
                let r = page.paths[*i].rect;
                for clip in &active {
                    let c = page.paths[*clip].rect;
                    let s = &mut shows[*i];
                    *s = [s[0].max(c[0]), s[1].max(c[1]), s[2].min(c[2]), s[3].min(c[3])];
                }
                if matches!(op.op.as_slice(), b"f" | b"F" | b"f*")
                    && let Some(clip) = active.last()
                {
                    let c = page.paths[*clip].rect;
                    if r[0] <= c[0] + 0.01 && r[1] <= c[1] + 0.01 && r[2] >= c[2] - 0.01 && r[3] >= c[3] - 0.01 {
                        shaping.insert(*clip);
                    }
                }
                if page.paths[*i].clips {
                    active.push(*i);
                }
            }
        }
    }
    (shows, shaping)
}
