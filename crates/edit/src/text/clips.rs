//! Clips follow what they show (Dokuman). When an edit moves what lies under a paragraph
//! ([`super::push`], [`super::pull`], [`super::wrap`]), a clipping path moves only as the drawing
//! it is: one that reaches up past the paragraph's bottom (a chart's, with its note inside it)
//! stayed where it was while everything in it went down, and the note's row was cut away, still
//! in the file but shown by nothing.
//!
//! The rule: after the move each thing shows exactly the part of it that showed before. For every
//! clip that something moves in, the first of these that keeps the rule is taken: the clip moved as
//! far as all that it holds; the clip as it would be anyway; the clip grown over the places it
//! held its things at before and after; the clip grown only over what showed. When none does
//! (growing it would show something it hides, or it is no plain rectangle and only part of what
//! it holds moves), the clip is left as it would be anyway.
//!
//! What is bent around the paragraph ([`super::boxes`]) shows its upper part where it was and its
//! lower part where that went, and the last rows of the paragraph itself are to show as much as
//! they did, lower down: a clip they stand in grows by the new rows.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use pdfcraft_content::Matrix;
use pdfcraft_cos::{Document, Object};

use super::boxes::{Bends, bent};
use super::interp::{Carry, interpret, union};
use super::push::{MAX_PATHS, PagePath, transformations};
use super::{EditError, content_streams, joined, page_dict};

/// Boxes that differ by no more than this (points) are the same, and a box no wider or higher
/// shows nothing.
const SAME: f64 = 0.01;
/// The least a drawn line reaches to either side: one of no width is still drawn.
const HAIRLINE: f64 = 0.1;
/// Most pairs of a clip and a thing in it that are looked at on one page; past it the clips stay
/// as they are.
const MAX_HELD: usize = 2_000_000;
/// The box of what may draw anywhere (a shading fills whatever the clip leaves).
const ANYWHERE: [f64; 4] = [-1e9, -1e9, 1e9, 1e9];

/// Something the page draws: the box it may draw in, and how far up it moves.
struct Drawn {
    rect: [f64; 4],
    up: f64,
    /// Whether it is a plain fill of that box, as far as its look goes (a fill or a shading, no
    /// line, text or picture).
    fills: bool,
    /// For what is bent: the height under which it goes down, and how far.
    bends: Option<[f64; 2]>,
}

impl Drawn {
    /// Whether all that shows of it in `clip` is the clip's own shape: a program draws the shade of
    /// a table's cell as a fill as large as the page, in a clip of the cell's box.
    fn backs(&self, clip: [f64; 4]) -> bool {
        self.fills && self.up == 0.0 && self.bends.is_none() && covers(self.rect, clip)
    }

    /// Where `rect`, a part of it or the clip it is in, is after the move.
    fn moved(&self, rect: [f64; 4]) -> [f64; 4] {
        match self.bends {
            Some([cut, down]) => bent(rect, cut, down),
            None => raised(rect, self.up),
        }
    }
}

/// The part of `a` in `b`; `None` when there is nothing to see of it.
fn within(a: [f64; 4], b: [f64; 4]) -> Option<[f64; 4]> {
    let r = [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])];
    (r[2] - r[0] > SAME && r[3] - r[1] > SAME).then_some(r)
}

fn raised(r: [f64; 4], up: f64) -> [f64; 4] {
    [r[0], r[1] + up, r[2], r[3] + up]
}

/// Whether `held`, drawn in the clip `old` before the move, shows the same part of itself after it
/// in the clip `new`.
fn shows_the_same(held: &[&Drawn], old: [f64; 4], new: [f64; 4]) -> bool {
    held.iter().all(|d| match (within(d.rect, old).map(|part| d.moved(part)), within(d.moved(d.rect), new)) {
        (Some(a), Some(b)) => a.iter().zip(b).all(|(a, b)| (a - b).abs() <= SAME),
        (None, None) => true,
        _ => false,
    })
}

/// Whether `a` covers all of `b`.
fn covers(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] <= b[0] + SAME && a[1] <= b[1] + SAME && a[2] >= b[2] - SAME && a[3] >= b[3] - SAME
}

/// Makes the clips of `page` follow what they show (see the module). `paths` are the page's paths
/// and `moves` those that move (index into `paths` → points down), whose clips this corrects:
/// it takes out those that go with the picture they belong to, and adds or takes out others.
/// `texts` are the text operators that move, with how far, and `pictures` the pictures (index
/// into [`crate::page_images`] → points down). `bends` are the boxes around the edited paragraph.
///
/// Gives the clips to draw anew: their `re` operator, and its box in user space. `None` on a page
/// with too much on it to tell: its clips move as drawings then, but for those of a text alone,
/// which the move of the text is to take along.
pub(super) fn follow(
    doc: &Document,
    page: usize,
    paths: &[PagePath],
    moves: &mut BTreeMap<usize, f64>,
    texts: &BTreeMap<usize, [f64; 2]>,
    pictures: &BTreeMap<usize, f64>,
    bends: &mut Bends,
) -> Result<Option<BTreeMap<usize, [f64; 4]>>, EditError> {
    let mut grown = BTreeMap::new();
    if !paths.iter().any(|p| p.clips)
        || (moves.is_empty() && texts.is_empty() && pictures.is_empty() && bends.paths.is_empty() && bends.text.is_none())
    {
        return Ok(Some(grown));
    }
    // Clips that the move of a picture takes along itself: moved here too, they would go twice as far.
    let with_picture = crate::images::clips_moving_with(doc, page, &pictures.keys().copied().collect::<Vec<_>>())?;
    let taken_along: BTreeSet<usize> =
        (0..paths.len()).filter(|i| paths[*i].clips && paths[*i].ops.iter().any(|op| with_picture.contains(op))).collect();
    moves.retain(|i, _| !taken_along.contains(i));
    // And those of a text alone, which are moved here, as the text is: the parts of a row of which
    // some are in a clip and some are not stay one row only when they are moved by the same means.
    let of_text = super::rewrite::clips_of_text(doc, page, texts)?;

    let p = page_dict(doc, page)?;
    let streams = content_streams(doc, &p.dict)?;
    let pieces = joined(&streams);
    let ops = super::held::ops(&pieces);
    let ctms = transformations(&ops);
    let found = if paths.len() < MAX_PATHS { contents(doc, page, paths, moves, texts, pictures, bends)? } else { None };
    let Some((mut drawn, held)) = found else {
        moves.retain(|i, _| !paths.get(*i).is_some_and(|p| p.ops.iter().any(|op| of_text.contains(op))));
        return Ok(None);
    };
    let crop = p.crop(doc);
    let own = |op: &usize| ops.get(*op).and_then(|o| streams.get(pieces.pieces_of(o).0)).is_some_and(|s| crate::place::is_own(doc, &s.entry));
    let clip = |path: usize, moves: &BTreeMap<usize, f64>| {
        let p = &paths[path];
        let with_text = || p.ops.first().and_then(|op| texts.get(op)).filter(|_| p.rule).map(|by| by[1]);
        Clip {
            rect: p.rect,
            goes: moves.get(&path).map(|down| -down).or_else(with_text).unwrap_or(0.0),
            plain: matches!(p.ops.as_slice(), [only] if ops.get(*only).is_some_and(|o| o.is("re")) && ctms.get(*only).is_some_and(upright)),
            free: !p.painted && p.ops.iter().all(|op| own(op) || of_text.contains(op)),
            covers: covers(p.rect, crop),
            bends: bends.paths.get(&path).map(|down| bent(p.rect, bends.cut, *down)),
        }
    };
    // A program may set one and the same clip again for each thing it draws (a chart's lines, and
    // each row of its note). Those go the same way where they can: rows that are left in clips at
    // different places read as different paragraphs.
    let clips: Vec<Clip> = held.iter().map(|(path, _)| clip(*path, moves)).collect();
    let mut alike: HashMap<([u64; 4], u64), Vec<usize>> = HashMap::new();
    for (at, c) in clips.iter().enumerate().filter(|(at, c)| c.plain && c.free && !taken_along.contains(&held[*at].0)) {
        alike.entry((c.rect.map(f64::to_bits), c.goes.to_bits())).or_default().push(at);
    }
    let mut shared: HashMap<usize, Goes> = HashMap::new();
    for group in alike.into_values().filter(|group| group.len() > 1) {
        let things: Vec<&Drawn> = group.iter().flat_map(|at| &held[*at].1).map(|i| &drawn[*i]).collect();
        if let Some(goes) = clips[group[0]].follow(&things) {
            shared.extend(group.into_iter().map(|at| (at, goes)));
        }
    }
    // A clip inside another is set after it: from the last to the first, what an inner clip hides
    // is known when the one around it is judged.
    for (at, (path, held)) in held.iter().enumerate().rev() {
        let clip = &clips[at];
        let things: Vec<&Drawn> = held.iter().map(|i| &drawn[*i]).collect();
        let goes = if taken_along.contains(path) { None } else { shared.get(&at).copied().or_else(|| clip.follow(&things)) };
        match goes {
            Some(Goes::Up(up)) if up != clip.goes => {
                moves.remove(path);
                if up != 0.0 {
                    moves.insert(*path, -up);
                }
            }
            Some(Goes::Grows(rect)) => {
                moves.remove(path);
                grown.insert(paths[*path].ops[0], rect);
            }
            Some(Goes::Up(_)) => {}
            None if taken_along.contains(path) => {}
            None => {
                // A clip that can't be bent without showing or hiding something else stays.
                if !paths[*path].painted {
                    bends.paths.remove(path);
                }
                continue;
            }
        }
        // What this clip hides of a thing, no clip around it can show.
        let went = if let Some(Goes::Up(up)) = goes { up } else { 0.0 };
        for i in held {
            if drawn[*i].backs(clip.rect) {
                drawn[*i].up = went;
                drawn[*i].bends = bends.paths.get(path).map(|down| [bends.cut, *down]);
            }
            drawn[*i].rect = within(drawn[*i].rect, clip.rect).unwrap_or([0.0; 4]);
        }
    }
    Ok(Some(grown))
}

/// What becomes of a clip.
#[derive(Clone, Copy)]
enum Goes {
    /// It moves this far up, or stays (0).
    Up(f64),
    /// It is this box from now on.
    Grows([f64; 4]),
}

/// A clip as it is before the move.
struct Clip {
    rect: [f64; 4],
    /// How far up it would go as the drawing it is.
    goes: f64,
    /// Whether it is an upright rectangle: `rect` is its shape then, else only the box around it.
    plain: bool,
    /// Whether it may be changed: not a path that is painted too, which moves with the drawings,
    /// nor the clip of an added item or a mark, which is theirs.
    free: bool,
    /// Whether it covers the whole page: it hides nothing of it then, and never goes away from it.
    covers: bool,
    /// Its box when it is bent itself: a clip that gives a fill the shape of the panel.
    bends: Option<[f64; 4]>,
}

impl Clip {
    /// Where the clip must go for `things`, all that is drawn in it, to show what they showed
    /// before; `None` when nothing that can be done to it does that.
    fn follow(&self, things: &[&Drawn]) -> Option<Goes> {
        if let Some(new) = self.bends {
            // One that is painted too is bent with the drawings.
            let (backs, held): (Vec<&Drawn>, Vec<&Drawn>) = things.iter().partition(|d| d.backs(self.rect));
            let fits = self.plain && self.free && backs.iter().all(|d| covers(d.rect, new)) && shows_the_same(&held, self.rect, new);
            return fits.then_some(Goes::Grows(new));
        }
        // A fill that stays and that the clip gives its shape goes along with the clip.
        let (backs, held): (Vec<&Drawn>, Vec<&Drawn>) = things.iter().partition(|d| d.backs(self.rect));
        let backed = |up: f64| backs.iter().all(|d| covers(d.rect, raised(self.rect, up)));
        let Some(first) = held.first() else { return backed(self.goes).then_some(Goes::Up(self.goes)) };
        let together = held.iter().all(|d| d.bends.is_none() && (d.up - first.up).abs() <= 1e-9).then_some(first.up);
        let may = |up: f64| backed(up) && (up == self.goes || (self.free && (up == 0.0 || !self.covers)));
        if let Some(up) = together.filter(|up| may(*up)) {
            return Some(Goes::Up(up));
        }
        if self.plain && backed(self.goes) && shows_the_same(&held, self.rect, raised(self.rect, self.goes)) {
            return Some(Goes::Up(self.goes));
        }
        let fits = |new: &[f64; 4]| self.plain && shows_the_same(things, self.rect, *new);
        let places = things.iter().map(|d| d.moved(self.rect)).fold(self.rect, union);
        let shown = things.iter().filter_map(|d| within(d.rect, self.rect).map(|r| d.moved(r))).fold(self.rect, union);
        [places, shown].into_iter().find(|new| self.free && fits(new)).map(Goes::Grows)
    }
}

/// Whether `m` turns upright boxes into upright boxes, and back.
fn upright(m: &Matrix) -> bool {
    let [a, b, c, d, _, _] = m.0;
    m.invert().is_some() && ((b == 0.0 && c == 0.0) || (a == 0.0 && d == 0.0))
}

/// What a page draws, and for each of its clips (index into the page's paths, in the order they
/// are set) what is drawn in it.
type Contents = (Vec<Drawn>, Vec<(usize, Vec<usize>)>);

/// The [`Contents`] of `page`, or `None` when there is too much to look at.
fn contents(
    doc: &Document,
    page: usize,
    paths: &[PagePath],
    moves: &BTreeMap<usize, f64>,
    texts: &BTreeMap<usize, [f64; 2]>,
    pictures: &BTreeMap<usize, f64>,
    bends: &Bends,
) -> Result<Option<Contents>, EditError> {
    let p = page_dict(doc, page)?;
    let ops = super::held::ops(&joined(&content_streams(doc, &p.dict)?));
    let resources = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let states = resources.get(b"ExtGState").and_then(|g| doc.dict(g)).unwrap_or_default();
    let mut shown: HashMap<usize, Vec<[f64; 4]>> = HashMap::new();
    for s in interpret(doc, &ops, &resources, &mut HashMap::new(), &mut Carry::new(), None, None)? {
        // Spaces draw nothing.
        if !(s.ink.is_empty() && s.decodable) {
            shown.entry(s.op).or_default().push(s.rect);
        }
    }
    let images: HashMap<usize, (usize, [f64; 4])> = crate::page_images(doc, page)?.iter().enumerate().map(|(i, m)| (m.op, (i, m.rect))).collect();
    let by_paint: HashMap<usize, usize> = paths.iter().enumerate().map(|(i, p)| (p.paint, i)).collect();

    let (mut drawn, mut held): Contents = (Vec::new(), Vec::new());
    let mut pairs = 0_usize;
    // The clips in force (indexes into `held`), and the width of lines.
    let (mut active, mut width): (Vec<usize>, f64) = (Vec::new(), 1.0);
    let mut saved: Vec<(usize, f64)> = Vec::new();
    let mut ctm = Matrix::IDENTITY;
    let mut ctms: Vec<Matrix> = Vec::new();
    for (index, op) in ops.iter().enumerate() {
        let mut add = |rect: [f64; 4], up: f64, fills: bool, bends: Option<[f64; 2]>| {
            pairs += active.len();
            active.iter().for_each(|c| held[*c].1.push(drawn.len()));
            drawn.push(Drawn { rect: if rect.iter().all(|v| v.is_finite()) { rect } else { ANYWHERE }, up, fills, bends });
        };
        match op.op.as_slice() {
            b"q" => {
                saved.push((active.len(), width));
                ctms.push(ctm);
            }
            b"Q" => {
                if let Some((clips, w)) = saved.pop() {
                    active.truncate(clips);
                    width = w;
                }
                ctm = ctms.pop().unwrap_or(ctm);
            }
            b"cm" => {
                if let Some(m) = Matrix::from_operands(&op.operands) {
                    ctm = m.then(&ctm);
                }
            }
            b"w" => width = op.num(0).unwrap_or(width),
            b"gs" => {
                let state = op.name(0).and_then(|n| states.get(n)).and_then(|s| doc.dict(s));
                width = state.and_then(|s| s.get(b"LW").and_then(|w| doc.resolve(w).as_f64())).unwrap_or(width);
            }
            b"Tj" | b"TJ" | b"'" | b"\"" => {
                // The edited paragraph's last row is to reach lower by its new rows.
                let grows = bends.text.as_ref().filter(|t| t.ops.contains(&index));
                let bends = grows.map(|t| [t.rect[1] + t.row * 0.25, t.down]);
                for rect in shown.remove(&index).unwrap_or_default() {
                    add(rect, texts.get(&index).map_or(0.0, |by| by[1]), false, bends);
                }
            }
            b"Do" => match images.get(&index) {
                Some((i, rect)) => add(*rect, pictures.get(i).map_or(0.0, |down| -down), false, None),
                None => add(ANYWHERE, 0.0, false, None),
            },
            b"sh" => add(ANYWHERE, 0.0, true, None),
            b"BI" => add(ctm.bbox([0.0, 0.0, 1.0, 1.0]), 0.0, false, None),
            b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n" => {
                let path = by_paint.get(&index).map(|i| (*i, &paths[*i]));
                if !op.is("n") {
                    match path {
                        Some((i, path)) => {
                            // An underline goes with its text.
                            let with_text = || path.ops.first().and_then(|op| texts.get(op)).map(|by| by[1]);
                            let up = moves.get(&i).map(|down| -down).or_else(with_text).unwrap_or(0.0);
                            let [a, b, c, d, _, _] = ctm.0;
                            let scale = a.hypot(b).max(c.hypot(d));
                            let strokes = !matches!(op.op.as_slice(), b"f" | b"F" | b"f*");
                            let pad = if strokes { (width.abs() * scale).max(HAIRLINE) } else { 0.0 };
                            let r = path.rect;
                            add([r[0] - pad, r[1] - pad, r[2] + pad, r[3] + pad], up, !strokes, bends.paths.get(&i).map(|down| [bends.cut, *down]));
                        }
                        // A path past the most that are read, or one of no points.
                        None => add(ANYWHERE, 0.0, false, None),
                    }
                }
                if let Some((i, _)) = path.filter(|(_, p)| p.clips) {
                    active.push(held.len());
                    held.push((i, Vec::new()));
                }
            }
            _ => {}
        }
        if pairs > MAX_HELD {
            return Ok(None);
        }
    }
    Ok(Some((drawn, held)))
}

/// The operands of a `re` that draws the box `rect` (user space) where `ctm` is in force.
pub(super) fn box_operands(rect: [f64; 4], ctm: &Matrix) -> Option<Vec<Object>> {
    let [x0, y0, x1, y1] = ctm.invert()?.bbox(rect);
    let nums = [x0, y0, x1 - x0, y1 - y0];
    nums.iter().all(|v| v.is_finite()).then(|| nums.map(Object::Real).to_vec())
}
