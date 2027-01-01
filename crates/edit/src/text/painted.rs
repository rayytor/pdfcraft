//! What a page paints, operator by operator: each text show, picture, shading and drawn path with
//! its box in user space and whether it leaves ink on the page. This is what the blank page check,
//! the content's bounds (Remove White Margins), splitting a page and the stacking order
//! ([`crate::objects::arrange_object`]) read.

use std::collections::HashSet;

use super::interp::{Carry, interpret};
use super::{
    ContentStream, Dict, Document, EditError, FormBudget, HashMap, Matrix, Object, Op, Read, content_streams, dropped_advances, form_call, joined,
    page_dict, resource_dict, rewritten_contents, show_side_effects, splice,
};
use crate::Rgb;
use crate::added::shapes::cubic_reach;

/// How much two colour components may differ and still look the same.
const SAME_COLOUR: f64 = 0.01;
/// How deep `q` may nest.
const MAX_SAVES: usize = 1024;

/// One painting operator of a page.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Painted {
    /// Its index among the page's streams parsed joined. What a form paints has the form's `Do`.
    pub op: usize,
    /// Its box in user space, within the clip in force.
    pub rect: [f64; 4],
    /// Whether it leaves ink: not invisible text, not fully transparent, and not in the colour of
    /// the page behind it.
    pub shows: bool,
    /// The page's background, not part of its content: a fill that covers the whole page, or one
    /// in the background's own colour, which shows only where it hides something.
    pub ground: bool,
    /// Whether it can be seen where it is, a background included: paint in the colour of what is
    /// behind it can't.
    pub seen: bool,
}

/// A page's content and what it paints, in painting order.
pub(crate) struct PagePaint {
    pub streams: Vec<ContentStream>,
    pub ops: std::rc::Rc<Vec<Op>>,
    pub painted: Vec<Painted>,
    /// What paints outside the page or the clip in force, where it can't be seen: the operators,
    /// as in [`Painted`], and their boxes.
    unseen: Vec<(usize, [f64; 4])>,
    /// Whether every stream and form could be read.
    pub whole: bool,
}

#[derive(Clone)]
struct State {
    ctm: Matrix,
    clip: [f64; 4],
    /// `None`: not a plain colour (a pattern, a separation…).
    fill: Option<Rgb>,
    stroke: Option<Rgb>,
    /// Whether the colour spaces are ones [`plain_colour`] reads.
    fill_plain: bool,
    stroke_plain: bool,
    fill_alpha: f64,
    stroke_alpha: f64,
    line_width: f64,
}

struct Walk<'a> {
    doc: &'a Document,
    page: [f64; 4],
    /// The colour of the page behind what is painted next; `None` when it isn't one colour.
    ground: Option<Rgb>,
    path: Vec<pdfcraft_cos::ObjRef>,
    budget: FormBudget,
    whole: bool,
    out: Vec<Painted>,
    unseen: Vec<(usize, [f64; 4])>,
}

fn within(a: [f64; 4], b: [f64; 4]) -> Option<[f64; 4]> {
    let r = [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])];
    (r.iter().all(|v| v.is_finite()) && r[2] >= r[0] && r[3] >= r[1]).then_some(r)
}

/// The plain colour an operator sets: `g`, `rg` and `k`, and `sc`/`scn` told by how many
/// components it has. `None` for anything else.
fn plain_colour(op: &Op) -> Option<Rgb> {
    if op.operands.iter().any(|o| o.as_f64().is_none()) {
        return None;
    }
    match op.operands.len() {
        1 => op.nums::<1>().map(|[g]| [g; 3]),
        3 => op.nums::<3>(),
        4 => op.nums::<4>().map(|[c, m, y, k]| [(1.0 - c) * (1.0 - k), (1.0 - m) * (1.0 - k), (1.0 - y) * (1.0 - k)]),
        _ => None,
    }
}

/// Whether `cs` selects a space whose components are gray, RGB or CMYK (a device, calibrated or
/// ICC space), so that [`plain_colour`] can read its colours.
fn plain_space(doc: &Document, resources: &Dict, op: &Op) -> bool {
    let plain = |n: &[u8]| matches!(n, b"DeviceGray" | b"DeviceRGB" | b"DeviceCMYK" | b"CalGray" | b"CalRGB" | b"ICCBased");
    let Some(name) = op.name(0) else { return false };
    if plain(name) {
        return true;
    }
    let mut held = None;
    let Some(space) = resource_dict(doc, resources, b"ColorSpace", &mut held).and_then(|c| c.get(name)).map(|o| doc.resolve(o)) else { return false };
    match &*space {
        Object::Array(a) => a.first().is_some_and(|f| doc.resolve(f).as_name().is_some_and(plain)),
        other => other.as_name().is_some_and(plain),
    }
}

impl Walk<'_> {
    /// Whether paint of `colour` at `alpha` can be seen on the page behind it.
    fn seen(&self, colour: Option<Rgb>, alpha: f64) -> bool {
        alpha > 0.0
            && match (colour, self.ground) {
                (Some(c), Some(g)) => c.iter().zip(g).any(|(a, b)| (a - b).abs() > SAME_COLOUR),
                _ => true,
            }
    }

    fn covers_page(&self, r: [f64; 4]) -> bool {
        let p = self.page;
        let (tx, ty) = ((p[2] - p[0]) * 0.005, (p[3] - p[1]) * 0.005);
        r[0] <= p[0] + tx && r[1] <= p[1] + ty && r[2] >= p[2] - tx && r[3] >= p[3] - ty
    }

    fn push(&mut self, op: usize, rect: [f64; 4], clip: [f64; 4], shows: bool, ground: bool) {
        // A clip without area lets nothing through, however thin what is drawn may be.
        match within(rect, clip).filter(|_| clip[2] > clip[0] && clip[3] > clip[1]) {
            Some(rect) => self.out.push(Painted { op, rect, shows, ground, seen: shows }),
            None => self.unseen.push((op, rect)),
        }
    }

    /// `outer`: the operator of the page that draws the form `ops` are in.
    fn run(&mut self, ops: &[Op], resources: &Dict, mut st: State, outer: Option<usize>) -> Result<(), EditError> {
        let mut carry = Carry::new();
        carry.ts.ctm = st.ctm;
        let shown = interpret(self.doc, ops, resources, &mut HashMap::new(), &mut carry, None, None)?;
        let mut texts: HashMap<usize, Vec<_>> = HashMap::new();
        for s in shown {
            texts.entry(s.op).or_default().push(s);
        }
        let mut held = None;
        let none = Dict::new();
        let states = resource_dict(self.doc, resources, b"ExtGState", &mut held).unwrap_or(&none);
        let mut saved: Vec<State> = Vec::new();
        let mut pts: Vec<[f64; 2]> = Vec::new();
        let (mut at, mut curved, mut clips) = ([0.0; 2], false, false);
        for (i, op) in ops.iter().enumerate() {
            let index = outer.unwrap_or(i);
            let apply = |x: f64, y: f64| {
                let (x, y) = st.ctm.apply(x, y);
                [x, y]
            };
            match op.op.as_slice() {
                b"q" if saved.len() < MAX_SAVES => saved.push(st.clone()),
                b"q" => return Err(EditError::Invalid("the page graphics state is nested too deeply".into())),
                b"Q" => st = saved.pop().unwrap_or(st),
                b"cm" => {
                    if let Some(m) = op.nums::<6>() {
                        st.ctm = Matrix(m).then(&st.ctm);
                    }
                }
                b"g" | b"rg" | b"k" => (st.fill, st.fill_plain) = (plain_colour(op), true),
                b"G" | b"RG" | b"K" => (st.stroke, st.stroke_plain) = (plain_colour(op), true),
                b"sc" | b"scn" => st.fill = plain_colour(op).filter(|_| st.fill_plain),
                b"SC" | b"SCN" => st.stroke = plain_colour(op).filter(|_| st.stroke_plain),
                b"cs" => {
                    st.fill_plain = plain_space(self.doc, resources, op);
                    st.fill = st.fill_plain.then_some([0.0; 3]);
                }
                b"CS" => {
                    st.stroke_plain = plain_space(self.doc, resources, op);
                    st.stroke = st.stroke_plain.then_some([0.0; 3]);
                }
                b"w" => st.line_width = op.num(0).unwrap_or(st.line_width),
                b"gs" => {
                    let params = op.name(0).and_then(|n| states.get(n)).map(|o| self.doc.resolve(o));
                    if let Some(d) = params.as_ref().and_then(|o| o.as_dict()) {
                        let num = |key: &[u8]| d.get(key).and_then(|o| self.doc.resolve(o).as_f64());
                        st.fill_alpha = num(b"ca").unwrap_or(st.fill_alpha);
                        st.stroke_alpha = num(b"CA").unwrap_or(st.stroke_alpha);
                        st.line_width = num(b"LW").unwrap_or(st.line_width);
                    }
                }
                b"m" | b"l" => {
                    if let Some([x, y]) = op.nums::<2>() {
                        at = apply(x, y);
                        pts.push(at);
                    }
                }
                b"c" | b"v" | b"y" => {
                    let n: Vec<f64> = op.operands.iter().filter_map(Object::as_f64).collect();
                    let (c1, c2, end) = match (op.op.as_slice(), n.as_slice()) {
                        (b"c", [a, b, c, d, e, f]) => (apply(*a, *b), apply(*c, *d), apply(*e, *f)),
                        (b"v", [c, d, e, f]) => (at, apply(*c, *d), apply(*e, *f)),
                        (b"y", [a, b, e, f]) => (apply(*a, *b), apply(*e, *f), apply(*e, *f)),
                        _ => continue,
                    };
                    pts.extend(cubic_reach(at, c1, c2, end));
                    at = end;
                    curved = true;
                }
                b"re" => {
                    if let Some([x, y, w, h]) = op.nums::<4>() {
                        pts.extend([apply(x, y), apply(x + w, y), apply(x + w, y + h), apply(x, y + h)]);
                        at = apply(x, y);
                    }
                }
                b"W" | b"W*" => clips = true,
                b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n" => {
                    let path = std::mem::take(&mut pts);
                    let (was_curved, was_clip) = (std::mem::take(&mut curved), std::mem::take(&mut clips));
                    let boxed = path
                        .iter()
                        .map(|p| [p[0], p[1], p[0], p[1]])
                        .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
                        .filter(|r| r.iter().all(|v| v.is_finite()));
                    if let Some(r) = boxed {
                        let fills = !matches!(op.op.as_slice(), b"S" | b"s" | b"n");
                        let strokes = !matches!(op.op.as_slice(), b"f" | b"F" | b"f*" | b"n");
                        if fills && !was_curved && path.len() <= 5 && within(r, st.clip).is_some_and(|r| self.covers_page(r)) {
                            let seen = self.seen(st.fill, st.fill_alpha);
                            self.out.push(Painted { op: index, rect: self.page, shows: false, ground: true, seen });
                            if st.fill_alpha >= 1.0 {
                                self.ground = st.fill;
                            } else if self.seen(st.fill, st.fill_alpha) {
                                self.ground = None;
                            }
                        } else if fills || strokes {
                            let [a, b, c, d, _, _] = st.ctm.0;
                            let pad = if strokes { st.line_width.abs() * (a * d - b * c).abs().sqrt() / 2.0 } else { 0.0 };
                            let shows = (fills && self.seen(st.fill, st.fill_alpha)) || (strokes && self.seen(st.stroke, st.stroke_alpha));
                            let ground = fills && !shows && st.fill_alpha >= 1.0;
                            self.push(index, [r[0] - pad, r[1] - pad, r[2] + pad, r[3] + pad], st.clip, shows, ground);
                        }
                        if was_clip {
                            // A clip that leaves nothing hides what follows it.
                            st.clip = within(st.clip, r).unwrap_or([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY]);
                        }
                    }
                }
                b"Tj" | b"TJ" | b"'" | b"\"" => {
                    for s in texts.remove(&i).unwrap_or_default() {
                        let mode = s.state.render_mode;
                        let (fill, stroke) = (matches!(mode, 0 | 2 | 4 | 6), matches!(mode, 1 | 2 | 5 | 6));
                        let colour = |ops: &[Op]| match ops {
                            [] => Some([0.0; 3]),
                            [space, .., set] if space.is("cs") || space.is("CS") => {
                                plain_colour(set).filter(|_| plain_space(self.doc, resources, space))
                            }
                            [.., set] => plain_colour(set),
                        };
                        let (fa, sa) = s.state.gs.alphas();
                        let seen = (fill && self.seen(colour(&s.state.fill), fa)) || (stroke && self.seen(colour(&s.state.stroke), sa));
                        let ink = s.ink.iter().copied().reduce(super::interp::union);
                        // Letters without a Unicode value still draw.
                        let blank = ink.is_none() && s.decodable;
                        self.push(index, ink.unwrap_or(s.rect), st.clip, seen && !blank, false);
                    }
                }
                b"sh" => {
                    if self.covers_page(st.clip) {
                        self.out.push(Painted { op: index, rect: self.page, shows: false, ground: true, seen: st.fill_alpha > 0.0 });
                        self.ground = None;
                    } else {
                        self.push(index, st.clip, st.clip, st.fill_alpha > 0.0, false);
                    }
                }
                b"BI" => self.push(index, st.ctm.bbox([0.0, 0.0, 1.0, 1.0]), st.clip, st.fill_alpha > 0.0, false),
                b"Do" => {
                    let Some(name) = op.name(0) else { continue };
                    if let Some(form) = form_call(self.doc, resources, name, st.ctm, &self.path, &mut self.budget) {
                        let mut inner = st.clone();
                        inner.ctm = form.ctm;
                        inner.clip = match form.clip_box() {
                            Some(b) => within(st.clip, b).unwrap_or([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY]),
                            None => st.clip,
                        };
                        self.path.extend(form.obj);
                        self.run(&pdfcraft_content::parse(&form.data).ops, form.resources(resources), inner, Some(index))?;
                        if form.obj.is_some() {
                            self.path.pop();
                        }
                        continue;
                    }
                    let mut held = None;
                    let drawn = resource_dict(self.doc, resources, b"XObject", &mut held).and_then(|x| x.get(name)).map(|o| self.doc.resolve(o));
                    let image = matches!(drawn.as_deref(), Some(Object::Stream(s)) if s.dict.name(b"Subtype") == Some(b"Image"));
                    self.whole &= image;
                    self.push(index, st.ctm.bbox([0.0, 0.0, 1.0, 1.0]), st.clip, st.fill_alpha > 0.0 && image, false);
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// What `page` paints, in order.
pub(crate) fn page_paint(doc: &Document, page: usize) -> Result<PagePaint, EditError> {
    let p = page_dict(doc, page)?;
    let streams = content_streams(doc, &p.dict)?;
    let whole = streams.iter().all(|s| s.read == Read::Whole);
    let ops = super::held::ops(&joined(&streams));
    let resources = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let crop = p.crop(doc);
    let mut walk = Walk {
        doc,
        page: crop,
        ground: Some([1.0; 3]),
        path: Vec::new(),
        budget: FormBudget::new(pdfcraft_cos::DecodeBudget::page()),
        whole,
        out: Vec::new(),
        unseen: Vec::new(),
    };
    let start = State {
        ctm: Matrix::IDENTITY,
        clip: crop,
        fill: Some([0.0; 3]),
        stroke: Some([0.0; 3]),
        fill_plain: true,
        stroke_plain: true,
        fill_alpha: 1.0,
        stroke_alpha: 1.0,
        line_width: 1.0,
    };
    walk.run(&ops, &resources, start, None)?;
    let (painted, unseen, whole) = (walk.out, walk.unseen, walk.whole);
    Ok(PagePaint { streams, ops, painted, unseen, whole })
}

/// The box `[x0, y0, x1, y1]` (user space) of everything `page` (from 0) visibly draws: its text,
/// pictures, drawn shapes and added items, within the page. Left out are a background that covers
/// the whole page, invisible text, and paint in the background's own colour. Comments are not
/// content. `None` when the page draws nothing visible.
pub fn content_bounds(doc: &Document, page: usize) -> Result<Option<[f64; 4]>, EditError> {
    Ok(page_paint(doc, page)?.painted.iter().filter(|p| p.shows).map(|p| p.rect).reduce(super::interp::union))
}

/// The parts of each grouped artwork of `page` (from 0) that can be seen: the group's index in
/// [`crate::page_images`], and the boxes (user space, in painting order) of the letters, pictures and
/// shapes it paints. A group's own box can be far larger than what it paints: a book's program
/// writes the header its pages share as one group with a box the size of the page. A group that
/// paints nothing visible has no boxes. An error when the page's content can't all be read.
pub fn group_parts(doc: &Document, page: usize) -> Result<Vec<(usize, Vec<[f64; 4]>)>, EditError> {
    let groups: Vec<(usize, usize)> =
        crate::page_images(doc, page)?.iter().enumerate().filter(|(_, image)| image.is_form).map(|(i, image)| (i, image.op)).collect();
    if groups.is_empty() {
        return Ok(Vec::new());
    }
    let paint = page_paint(doc, page)?;
    if !paint.whole {
        return Err(EditError::Invalid("the page's content could not be completely read".into()));
    }
    let mut parts: HashMap<usize, Vec<[f64; 4]>> = HashMap::new();
    for p in paint.painted.iter().filter(|p| p.seen) {
        parts.entry(p.op).or_default().push(p.rect);
    }
    Ok(groups.into_iter().map(|(i, op)| (i, parts.remove(&op).unwrap_or_default())).collect())
}

/// Whether `page` (from 0) shows nothing: no content ([`content_bounds`]) and no visible comment or
/// form field. A page whose content can't all be read counts as not blank.
pub fn page_is_blank(doc: &Document, page: usize) -> Result<bool, EditError> {
    let paint = page_paint(doc, page)?;
    if !paint.whole || paint.painted.iter().any(|p| p.shows) {
        return Ok(false);
    }
    let p = page_dict(doc, page)?;
    let annots = p.dict.get(b"Annots").map(|a| doc.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default();
    Ok(!annots.iter().any(|a| {
        let annot = doc.resolve(a);
        let Some(d) = annot.as_dict() else { return false };
        // Hidden (bit 2) or not shown on screen (bit 6); links and pop-ups draw nothing themselves.
        let hidden = d.int(b"F").unwrap_or(0) & 0b10_0010 != 0;
        !hidden && !matches!(d.name(b"Subtype"), Some(b"Link" | b"Popup"))
    }))
}

/// Takes what `page` paints wholly outside `rect` (user space) out of its content: the other
/// halves of a split page, which would otherwise stay in the file and be found by a search. What
/// reaches into `rect`, or can't be placed, stays, and so do added items. A page whose content
/// can't all be read is left as it is.
pub fn drop_outside(doc: &mut Document, page: usize, rect: [f64; 4]) -> Result<(), EditError> {
    let paint = page_paint(doc, page)?;
    if !paint.whole {
        return Ok(());
    }
    let pieces = joined(&paint.streams);
    let mut inside: HashMap<usize, bool> = HashMap::new();
    for p in &paint.painted {
        inside.insert(p.op, true);
    }
    for (op, r) in &paint.unseen {
        // Letters can reach a little past their box.
        let pad = 2.0 + (r[3] - r[1]).min(r[2] - r[0]).min(40.0) / 4.0;
        let near = r[0] < rect[2] + pad && r[2] > rect[0] - pad && r[1] < rect[3] + pad && r[3] > rect[1] - pad;
        *inside.entry(*op).or_default() |= near;
    }
    let mut mode: Vec<i64> = vec![0];
    let mut clipping = HashSet::new();
    for (i, op) in paint.ops.iter().enumerate() {
        match op.op.as_slice() {
            b"q" => mode.push(mode.last().copied().unwrap_or(0)),
            b"Q" if mode.len() > 1 => {
                mode.pop();
            }
            b"Tr" => {
                if let (Some(m), Some(v)) = (mode.last_mut(), op.num(0)) {
                    *m = v as i64;
                }
            }
            _ if mode.last().is_some_and(|m| *m >= 4) => {
                clipping.insert(i);
            }
            _ => {}
        }
    }
    let added = |i: &usize| {
        let stream = paint.ops.get(*i).and_then(|op| paint.streams.get(pieces.pieces_of(op).0));
        stream.is_some_and(|s| crate::place::stream_tag(doc, &s.entry).as_deref() == Some("Added"))
    };
    let drop: HashSet<usize> = inside.into_iter().filter(|(i, inside)| !inside && !clipping.contains(i) && !added(i)).map(|(i, _)| i).collect();
    if drop.is_empty() {
        return Ok(());
    }
    let p = page_dict(doc, page)?;
    let resources = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let shows: HashSet<usize> =
        drop.iter().copied().filter(|i| paint.ops.get(*i).is_some_and(|o| matches!(o.op.as_slice(), b"Tj" | b"TJ" | b"'" | b"\""))).collect();
    let mut advances = dropped_advances(doc, &paint.ops, &resources, &shows);
    let data = splice(&pieces, &paint.ops, |i| {
        let Some(op) = paint.ops.get(i).filter(|_| drop.contains(&i)) else { return (Vec::new(), true) };
        if shows.contains(&i) {
            let mut left = show_side_effects(op);
            left.extend(advances.remove(&i));
            return (left, false);
        }
        match op.op.as_slice() {
            b"Do" | b"sh" | b"BI" => (Vec::new(), false),
            _ => (vec![Op::new("n", Vec::new())], false),
        }
    });
    let contents = rewritten_contents(doc, &paint.streams, data)?;
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(())
}
