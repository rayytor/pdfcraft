//! Edit a PDF ▸ Copy, Cut and Paste of objects selected together (#5989): paragraphs, images,
//! Form artwork and added content, pasted as page content that draws the same.
//!
//! A copy is a content stream of its own that draws the objects and nothing else, in the page's
//! user space, with the resources it names. It replays every state operator of the page up to
//! the last object (transformations, clips, colours, ExtGStates, text state), so each object is
//! drawn in the state it had, and leaves out what paints anything else: other text, images,
//! shadings and paths (a path that clips is kept, without its paint). Each copied text-showing
//! operator is placed by its own text matrix, which is where its glyphs start, so the text
//! positioning between operators is left out. Marked content is left out too, but for what tells a
//! text's underlines and superscripts: a paste is untagged and in no layer. Content that flows to
//! another page also keeps its paragraphs' numbers and settings, and which rows a wrap began
//! ([`FlowMarks`]).
//!
//! A paste draws that stream on top of the page through Ungroup's merge ([`ungroup_ops`]): the
//! copy is read as Form artwork whose resources join the page's under names that don't clash,
//! moved by the offset, with the patterns it paints moved along. Its resources must already be
//! the target document's: the engine copies them over first when the copy came from another
//! document.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use pdfcraft_content::{Matrix, Op, serialize_ops};
use pdfcraft_cos::{Dict, Document, ObjRef, Object, Stream};

use super::{EditableObject, MAX_COORDINATE, MAX_MOVE_OBJECTS, ObjectKind, ObjectTarget, checked_streams, editable_objects, valid_rect};
use crate::EditError;
use crate::ungroup::{CATEGORIES, DEFAULT_SPACES, MAX_FORM_BYTES, Ungrouped, page_blend_space, resource_operand, ungroup_ops};

/// How deep the copied graphics state may nest (`q`), as the page's own may.
const MAX_NESTING: usize = 1024;

/// Objects copied from one page: what [`paste_objects`] draws again.
#[derive(Clone, Debug, PartialEq)]
pub struct CopiedObjects {
    /// A content stream that draws the objects alone, in the source page's user space: its `q`
    /// and `Q` balance and its text objects close.
    pub content: Vec<u8>,
    /// The resources `content` names, as the source page has them: references are into the
    /// document the copy came from.
    pub resources: Dict,
    /// The union of the objects' boxes (user space of the source page).
    pub rect: [f64; 4],
    /// The objects as [`editable_objects`] listed them, in inventory order.
    pub objects: Vec<EditableObject>,
    /// The added shapes among them, which a paste adds as shapes again, so that they stay
    /// editable. `content` doesn't draw them.
    pub shapes: Vec<CopiedShape>,
}

/// An added shape copied with other objects.
#[derive(Clone, Debug, PartialEq)]
pub struct CopiedShape {
    /// In the display space of the page it came from.
    pub shape: crate::PageShape,
    /// That page's matrix from display space to user space.
    pub view: [f64; 6],
    /// Whether it lies behind the other copied objects rather than in front of them.
    pub behind: bool,
}

impl CopiedShape {
    /// The shape on a page with the matrix `view`, moved by `offset` in user space: upright there
    /// as it was in user space, whatever the two pages' rotations.
    fn on(&self, view: [f64; 6], offset: [f64; 2]) -> Result<crate::PageShape, EditError> {
        let back = Matrix(view).invert().ok_or_else(|| EditError::Invalid("the page's view matrix is degenerate".into()))?;
        let m = Matrix(self.view).then(&Matrix::translate(offset[0], offset[1])).then(&back);
        let centre = |s: &crate::PageShape| {
            let r = s.unrotated_bounds();
            ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0)
        };
        let [a, b, ..] = m.0;
        let scaled = self.shape.clone().scaled(a.hypot(b));
        let (from, to) = (centre(&scaled), m.apply(centre(&self.shape).0, centre(&self.shape).1));
        let moved = scaled.translated(to.0 - from.0, to.1 - from.1);
        let turned = b.atan2(a).to_degrees();
        Ok(crate::PageShape { rotation: if turned.abs() < 1e-6 { moved.rotation } else { (moved.rotation + turned).rem_euclid(360.0) }, ..moved })
    }
}

impl CopiedObjects {
    /// The text of the copied paragraphs and text boxes, one per line: what the system clipboard
    /// gets for other applications.
    pub fn text(&self) -> String {
        self.objects.iter().filter_map(|o| o.text.as_deref()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n")
    }
}

/// Copy `targets` (references from one [`editable_objects`] inventory of `page`). The document
/// is not changed.
pub fn copy_objects(doc: &Document, page: usize, targets: &[ObjectTarget]) -> Result<CopiedObjects, EditError> {
    if targets.is_empty() {
        return Err(EditError::Invalid("select between 1 and 1000 objects to copy".into()));
    }
    copy(doc, page, targets, &[], None)
}

/// [`copy_objects`] with shapes the page's content paints besides: `paths` names each by the
/// operator that paints it, with its box. The copy draws them too, each in its place in the
/// page's drawing order (content pulled back from the next page takes its rules and boxes along).
///
/// This copy also keeps the `/ActualText` spans around the text it shows: in a font whose space
/// glyph has no Unicode value each space is told by such a span, and without them the moved
/// paragraphs would read with another character for every space.
pub(crate) fn copy_objects_with_paths(
    doc: &Document,
    page: usize,
    targets: &[ObjectTarget],
    paths: &[(usize, [f64; 4])],
    renumbered: &BTreeSet<u64>,
) -> Result<CopiedObjects, EditError> {
    copy(doc, page, targets, paths, Some(renumbered))
}

/// With `flow` the content flows to another page: see [`copy_objects_with_paths`].
fn copy(
    doc: &Document,
    page: usize,
    targets: &[ObjectTarget],
    paths: &[(usize, [f64; 4])],
    flow: Option<&BTreeSet<u64>>,
) -> Result<CopiedObjects, EditError> {
    let spans = flow.is_some();
    if (targets.is_empty() && paths.is_empty()) || targets.len() > MAX_MOVE_OBJECTS {
        return Err(EditError::Invalid("select between 1 and 1000 objects to copy".into()));
    }
    let mut inventory: BTreeMap<_, _> = editable_objects(doc, page)?.into_iter().map(|o| (o.target, o)).collect();
    let mut objects = Vec::with_capacity(targets.len());
    for target in targets.iter().collect::<BTreeSet<_>>() {
        objects
            .push(inventory.remove(target).ok_or_else(|| EditError::Invalid("a selected object no longer exists; select the objects again".into()))?);
    }
    if objects.len() != targets.len() {
        return Err(EditError::Invalid("an object was selected more than once".into()));
    }
    let indexes = |kind| objects.iter().filter(|o| o.target.kind == kind).map(|o| o.target.index).collect::<Vec<_>>();
    let streams = checked_streams(doc, page)?;
    let pieces = crate::text::joined(&streams);
    let ops = crate::text::held::ops(&pieces);
    let mut keep = crate::text::paragraph_ops(doc, page, &indexes(ObjectKind::Text), false)?;
    keep.extend(crate::images::image_ops(doc, page, &indexes(ObjectKind::Image))?);
    // Added content owns its stream: everything that stream paints is the item.
    let added = crate::added_on(doc, page);
    let shape_of = |i: usize| added.get(i).and_then(|a| if let crate::Content::Shape(s) = &a.content { Some((a.obj, s.clone())) } else { None });
    let shapes: Vec<_> = indexes(ObjectKind::Added).into_iter().filter_map(shape_of).collect();
    let owned = indexes(ObjectKind::Added)
        .into_iter()
        .filter(|i| shape_of(*i).is_none())
        .map(|i| {
            added.get(i).map(|a| a.obj).ok_or_else(|| EditError::Invalid("a selected added item no longer exists; select the objects again".into()))
        })
        .collect::<Result<BTreeSet<ObjRef>, _>>()?;
    if !owned.is_empty() {
        for (i, op) in ops.iter().enumerate() {
            let stream = streams.get(pieces.pieces_of(op).0).and_then(|s| s.entry.as_ref());
            if paints(op) && stream.is_some_and(|r| owned.contains(&r)) {
                keep.insert(i);
            }
        }
    }
    keep.extend(paths.iter().map(|(paint, _)| *paint));
    let p = pdfcraft_model::page(doc, page).ok_or(EditError::NoSuchPage(page))?;
    let res = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let shows = crate::text::show_starts(doc, &ops, &res)?;
    // Content flowing to another page leaves the page's text area behind.
    let within = objects
        .iter()
        .map(|o| o.rect)
        .chain(paths.iter().map(|(_, r)| *r))
        .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]);
    let crop = p.crop(doc);
    let text_area = within.filter(|_| spans).map(|within| TextArea { within, page: crop[3] - crop[1] });
    let drawn = if keep.is_empty() && !shapes.is_empty() {
        Vec::new()
    } else {
        replay(&ops, &keep, &shows, flow.map(|renumbered| FlowMarks::new(&ops, renumbered)), text_area)?
    };
    let view = p.view_matrix(doc);
    let first = keep.first().and_then(|i| ops.get(*i)).map(|op| pieces.pieces_of(op).0);
    let shapes = shapes
        .into_iter()
        .map(|(obj, shape)| {
            let stream = streams.iter().position(|s| s.entry.as_ref() == Some(obj));
            CopiedShape { shape, view, behind: stream < first }
        })
        .collect();
    let rect = objects
        .iter()
        .map(|o| o.rect)
        .chain(paths.iter().map(|(_, r)| *r))
        .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
        .unwrap_or_default();
    Ok(CopiedObjects { resources: used_resources(doc, &res, &drawn), content: serialize_ops(&drawn), rect, objects, shapes })
}

/// Whether `op` paints (rather than sets state or builds a path).
fn paints(op: &Op) -> bool {
    matches!(op.op.as_slice(), b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"Tj" | b"TJ" | b"'" | b"\"" | b"Do" | b"sh" | b"BI")
}

/// The page's operators up to the last of `keep`, painting only `keep` (see the module docs).
/// `shows`: where each text-showing operator starts ([`crate::text::show_starts`]). With `spans`,
/// an `/ActualText` span with an inline property list is kept around the copied text it holds; the
/// marks of underlines and superscripts ([`crate::text::marks_rule`]) always are.
///
/// `flow` is there for content flowing to another page: then the marks of its paragraphs are kept too
/// ([`FlowMarks`]).
///
/// With `text_area`, for content flowing to another page, the page's text area is left out
/// ([`TextArea`]).
fn replay<'a>(
    ops: &'a [Op],
    keep: &BTreeSet<usize>,
    shows: &HashMap<usize, (Matrix, i64)>,
    mut flow: Option<FlowMarks<'a>>,
    text_area: Option<TextArea>,
) -> Result<Vec<Op>, EditError> {
    let spans = flow.is_some();
    let Some(&last) = keep.last() else { return Err(EditError::Invalid("the selected objects draw nothing to copy".into())) };
    let mut out = Vec::new();
    let (mut depth, mut in_text) = (0usize, false);
    let (mut path, mut clips) = (Vec::new(), false);
    let (mut ctm, mut saved) = (Matrix::IDENTITY, Vec::new());
    // The marked-content sequences open now: an `/ActualText` span's operator, and whether the
    // copy has opened it (it does when the first copied text in it is shown).
    let mut marked: Vec<Option<(&Op, bool)>> = Vec::new();
    let open_spans = |marked: &mut Vec<Option<(&Op, bool)>>, out: &mut Vec<Op>, which: &dyn Fn(&Op) -> bool| {
        for (span, open) in marked.iter_mut().flatten().filter(|(span, _)| which(span)) {
            if !std::mem::replace(open, true) {
                out.push((*span).clone());
            }
        }
    };
    let close_spans = |marked: &mut Vec<Option<(&Op, bool)>>, out: &mut Vec<Op>| {
        for (_, open) in marked.iter_mut().rev().flatten() {
            if std::mem::take(open) {
                out.push(Op::new("EMC", Vec::new()));
            }
        }
    };
    for (i, op) in ops.iter().enumerate().take(last.saturating_add(1)) {
        let kept = keep.contains(&i);
        match op.op.as_slice() {
            b"q" => {
                if depth >= MAX_NESTING {
                    return Err(EditError::Invalid("the page graphics state is nested too deeply".into()));
                }
                depth += 1;
                saved.push(ctm);
                out.push(op.clone());
            }
            // An unmatched `Q` restores nothing; the renderer ignores it too.
            b"Q" if depth > 0 => {
                depth -= 1;
                ctm = saved.pop().unwrap_or(ctm);
                out.push(op.clone());
            }
            b"cm" => {
                if let Some(m) = Matrix::from_operands(&op.operands) {
                    ctm = m.then(&ctm);
                }
                out.push(op.clone());
            }
            b"BT" if !in_text => {
                in_text = true;
                out.push(op.clone());
            }
            b"ET" if in_text => {
                // A span the copy opened inside this text object ends in it.
                close_spans(&mut marked, &mut out);
                in_text = false;
                out.push(op.clone());
            }
            b"Q" | b"BT" | b"ET" => {}
            b"m" | b"l" | b"c" | b"v" | b"y" | b"re" | b"h" => path.push(op.clone()),
            b"W" | b"W*" => {
                clips = true;
                path.push(op.clone());
            }
            b"n" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" => {
                if kept {
                    open_spans(&mut marked, &mut out, &crate::text::marks_rule);
                }
                if kept || (clips && !text_area.is_some_and(|u| u.leaves_out(&path, &ctm))) {
                    out.append(&mut path);
                    out.push(if kept { op.clone() } else { Op::new("n", Vec::new()) });
                }
                path.clear();
                clips = false;
            }
            b"Tj" | b"TJ" | b"'" | b"\"" => {
                // `"` sets the spacing for what follows, shown or not.
                if op.is("\"") {
                    for (name, value) in ["Tw", "Tc"].into_iter().zip(op.operands.iter().take(2)) {
                        if value.as_f64().is_some() {
                            out.push(Op::new(name, vec![value.clone()]));
                        }
                    }
                }
                let marks = flow.as_mut().map(|f| f.before_text(kept)).unwrap_or_default();
                match shows.get(&i) {
                    Some((tm, _)) if kept => {
                        out.extend(marks);
                        open_spans(&mut marked, &mut out, &|span| !crate::text::marks_rule(span));
                        out.push(Op::new("Tm", tm.0.map(Object::Real).to_vec()));
                        out.push(if op.is("TJ") { op.clone() } else { Op::new("Tj", op.operands.last().cloned().into_iter().collect()) });
                    }
                    // Its glyphs clip what follows, which leaving them out would not.
                    Some((_, mode)) if *mode >= 4 => {
                        return Err(EditError::Invalid(
                            "text used as a clipping path is drawn before the selected objects, so they can't be copied".into(),
                        ));
                    }
                    _ => {}
                }
            }
            // Each copied show sets its own text matrix; `TD` also sets the leading.
            b"TD" => {
                if let Some([_, y]) = op.nums::<2>() {
                    out.push(Op::new("TL", vec![Object::Real(-y)]));
                }
            }
            b"BDC" | b"BMC" => {
                if let Some(flow) = flow.as_mut() {
                    flow.read(op);
                }
                let actual_text = spans
                    && op.is("BDC")
                    && op.operands.len() == 2
                    && op.operands.get(1).and_then(Object::as_dict).is_some_and(|d| d.len() == 1 && d.get(b"ActualText").is_some());
                let own = crate::text::marks_rule(op) || crate::text::marks_script(op);
                marked.push((actual_text || own).then_some((op, false)));
            }
            b"EMC" => {
                if let Some(Some((_, true))) = marked.pop() {
                    out.push(op.clone());
                }
            }
            b"Td" | b"Tm" | b"T*" | b"MP" | b"DP" => {}
            b"Do" | b"sh" | b"BI" => {
                if kept {
                    out.push(op.clone());
                }
            }
            _ => out.push(op.clone()),
        }
    }
    close_spans(&mut marked, &mut out);
    if in_text {
        out.push(Op::new("ET", Vec::new()));
    }
    out.extend(std::iter::repeat_with(|| Op::new("Q", Vec::new())).take(depth));
    Ok(out)
}

/// The empty markers Dokuman writes before a paragraph's rows, for content flowing to another page:
/// its paragraphs' numbers with their settings (`/PCPara`), and which rows a wrap or a typed line end
/// began (`/PCSoft`, `/PCHard`). Each stands before the next text shown, and goes along with it.
struct FlowMarks<'a> {
    /// The number markers of the page that say settings, by number: a paragraph says them once, and
    /// the part of one that moves on needs them too.
    settings: HashMap<u64, &'a Op>,
    /// The numbers left behind: what carries one becomes a paragraph of its own.
    renumbered: &'a BTreeSet<u64>,
    /// The numbers the copy has given the settings of.
    said: BTreeSet<u64>,
    /// The markers read since the last text.
    waiting: Vec<&'a Op>,
}

impl<'a> FlowMarks<'a> {
    fn new(ops: &'a [Op], renumbered: &'a BTreeSet<u64>) -> Self {
        let mut settings = HashMap::new();
        for op in ops {
            if let Some((id, true)) = crate::text::paragraph_mark(op) {
                settings.entry(id).or_insert(op);
            }
        }
        Self { settings, renumbered, said: BTreeSet::new(), waiting: Vec::new() }
    }

    fn read(&mut self, op: &'a Op) {
        if matches!(op.name(0), Some(b"PCPara" | b"PCSoft" | b"PCHard")) {
            self.waiting.push(op);
        }
    }

    /// The markers to write before the text shown next, which the copy has when `kept`.
    fn before_text(&mut self, kept: bool) -> Vec<Op> {
        let waiting = std::mem::take(&mut self.waiting);
        if !kept {
            return Vec::new();
        }
        let mut out = Vec::new();
        // A page without numbers stays as its text reads.
        if !waiting.iter().any(|op| crate::text::paragraph_mark(op).is_some()) {
            return out;
        }
        for op in waiting {
            let op = match crate::text::paragraph_mark(op) {
                Some((id, _)) if self.renumbered.contains(&id) => continue,
                Some((id, _)) if self.said.insert(id) => self.settings.get(&id).copied().unwrap_or(op),
                _ => op,
            };
            out.extend([op.clone(), Op::new("EMC", Vec::new())]);
        }
        out
    }
}

/// A page's text area, as a clip that content flowing to another page (pulled back or pushed on)
/// leaves behind: a browser's PDF clips each page to it. What overflowed lies under it already,
/// and carried along with the content it went on hiding it on the other page.
#[derive(Clone, Copy)]
struct TextArea {
    /// The copied objects' boxes together (user space).
    within: [f64; 4],
    /// The page's height.
    page: f64,
}

impl TextArea {
    /// Whether the clipping path `path` (its construction operators and `W`, `ctm` mapping it to
    /// user space) is the text area: one rectangle as wide as the content and over half the page
    /// tall. A picture's crop is smaller.
    fn leaves_out(&self, path: &[Op], ctm: &Matrix) -> bool {
        let [rect, clip] = path else { return false };
        let (Some([x, y, w, h]), true) = (rect.nums::<4>().filter(|_| rect.is("re")), clip.is("W") || clip.is("W*")) else { return false };
        let m = ctm.0;
        if m[1].abs() > 1e-9 || m[2].abs() > 1e-9 {
            return false;
        }
        let (a, b) = (ctm.apply(x, y), ctm.apply(x + w, y + h));
        let r = [a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1)];
        // But for a point: a row of justified text reaches its column's edge.
        let wide = r[0] <= self.within[0] + 1.0 && r[2] >= self.within[2] - 1.0;
        r.iter().all(|v| v.is_finite()) && wide && r[3] - r[1] >= self.page * 0.5
    }
}

/// The entries of the page's resources `res` that `ops` name, and the default colour spaces,
/// which remap the device colours they paint (ISO 32000-2 §8.6.5.6).
fn used_resources(doc: &Document, res: &Dict, ops: &[Op]) -> Dict {
    let mut used: BTreeMap<&[u8], BTreeSet<&[u8]>> = BTreeMap::new();
    for op in ops {
        if let Ok(Some((cat, i))) = resource_operand(op)
            && let Some(Object::Name(name)) = op.operands.get(i)
        {
            used.entry(cat).or_default().insert(name.as_slice());
        }
    }
    let mut out = Dict::new();
    for cat in CATEGORIES {
        let Some(all) = res.get(cat).map(|d| doc.resolve(d)).and_then(|d| d.as_dict().cloned()) else { continue };
        let mut mine = Dict::new();
        for (key, value) in all.iter() {
            if used.get(cat).is_some_and(|u| u.contains(key.as_slice())) || (cat == b"ColorSpace" && DEFAULT_SPACES.contains(&key.as_slice())) {
                mine.set(key.clone(), value.clone());
            }
        }
        if !mine.is_empty() {
            out.set(cat.to_vec(), Object::Dict(mine));
        }
    }
    out
}

/// Paste `copied` on top of `page`, moved by `offset` (user space), as one change: its content
/// and the page's resources merged with its own. Its resources must be this document's.
pub fn paste_objects(doc: &mut Document, page: usize, copied: &CopiedObjects, offset: [f64; 2]) -> Result<(), EditError> {
    let r = copied.rect;
    if !offset.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE)
        || !valid_rect([r[0] + offset[0], r[1] + offset[1], r[2] + offset[0], r[3] + offset[1]])
    {
        return Err(EditError::Invalid("the paste position is out of range".into()));
    }
    if copied.shapes.is_empty() {
        return paste_content(doc, page, copied, offset);
    }
    let view = pdfcraft_model::page(doc, page).ok_or(EditError::NoSuchPage(page))?.view_matrix(doc);
    let mut work = doc.clone();
    let add = |work: &mut Document, behind: bool| -> Result<(), EditError> {
        for shape in copied.shapes.iter().filter(|s| s.behind == behind) {
            crate::add_content(work, page, &crate::Content::Shape(shape.on(view, offset)?))?;
        }
        Ok(())
    };
    add(&mut work, true)?;
    if !copied.content.is_empty() {
        paste_content(&mut work, page, copied, offset)?;
    }
    add(&mut work, false)?;
    *doc = work;
    Ok(())
}

/// [`paste_objects`] without the shapes.
fn paste_content(doc: &mut Document, page: usize, copied: &CopiedObjects, offset: [f64; 2]) -> Result<(), EditError> {
    let p = pdfcraft_model::page(doc, page).ok_or(EditError::NoSuchPage(page))?;
    crate::check_on_top(doc, &p)?;
    let res = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let mut xobjects = res.get(b"XObject").map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned()).unwrap_or_default();
    let name = (1..=xobjects.len().saturating_add(1))
        .map(|n| format!("PCPaste{n}").into_bytes())
        .find(|n| xobjects.get(n).is_none())
        .ok_or_else(|| EditError::Invalid("the page has too many resources".into()))?;
    // The copy as Form artwork, to draw inline as Ungroup does: its resources merge into the
    // page's, and patterns move with it. The form itself is never added to the document.
    let number = |v: f64| Object::Real(v);
    let mut form = Dict::new();
    form.set(b"Type".to_vec(), Object::name("XObject"));
    form.set(b"Subtype".to_vec(), Object::name("Form"));
    // Nothing of the copy is clipped: its glyphs and strokes may reach past its objects' boxes.
    form.set(b"BBox".to_vec(), Object::Array([-MAX_COORDINATE, -MAX_COORDINATE, MAX_COORDINATE, MAX_COORDINATE].map(number).to_vec()));
    form.set(b"Matrix".to_vec(), Object::Array(Matrix::translate(offset[0], offset[1]).0.map(number).to_vec()));
    form.set(b"Resources".to_vec(), Object::Dict(copied.resources.clone()));
    xobjects.set(name.clone(), Object::Stream(Stream::from_raw(form, copied.content.clone())));
    let mut with_copy = res;
    with_copy.set(b"XObject".to_vec(), Object::Dict(xobjects));
    let space = page_blend_space(doc, &p.dict);
    // Drawn by a `Do` of its own: not translucent, and in no path or text object.
    let draw = [Op::new("Do", vec![Object::Name(name.clone())])];
    let mut budget = pdfcraft_cos::DecodeBudget::new(MAX_FORM_BYTES, 0);
    let Ungrouped { ops, resources: mut merged, patterns, .. } =
        ungroup_ops(doc, &with_copy, &draw, 0, space.as_ref(), Matrix::translate(offset[0], offset[1]), &mut budget).map_err(|r| match r.error {
            EditError::Invalid(why) => {
                EditError::Invalid(why.replacen("this artwork can't be ungrouped", "the copied objects can't be pasted here", 1))
            }
            other => other,
        })?;
    let mut work = doc.clone();
    if let Some(mut x) = merged.get(b"XObject").and_then(Object::as_dict).cloned() {
        x.remove(&name);
        merged.set(b"XObject".to_vec(), Object::Dict(x));
    }
    if !patterns.is_empty() {
        let mut table = merged.get(b"Pattern").map(|x| work.resolve(x)).and_then(|x| x.as_dict().cloned()).unwrap_or_default();
        for (key, pattern) in patterns {
            table.set(key, Object::Ref(work.add(pattern)));
        }
        merged.set(b"Pattern".to_vec(), Object::Dict(table));
    }
    work.update_dict(p.obj, |d| d.set(b"Resources".to_vec(), Object::Dict(merged)))?;
    crate::place_tagged(&mut work, &p, "Pasted", serialize_ops(&ops), false)?;
    // Keep the page's objects selectable together, as a move does.
    editable_objects(&work, page)?;
    *doc = work;
    Ok(())
}

#[cfg(test)]
#[path = "clip_tests.rs"]
mod tests;
