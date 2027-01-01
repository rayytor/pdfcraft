use super::blocks::TextScript;
use super::fallback::{LetterWidths, is_type3_fallback, letter_widths};
use super::rewrite::vertical_advance;
use super::{Dict, Document, EditError, HashMap, Matrix, Metrics, Object, Op, Rc};
use std::collections::HashSet;

/// Text and graphics state captured for rewriting.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct TextState {
    pub(crate) font: Option<(String, f64)>,
    pub(crate) char_spacing: f64,
    pub(crate) word_spacing: f64,
    pub(crate) scale: f64,
    pub(super) leading: f64,
    pub(crate) rise: f64,
    pub(crate) fill: Vec<Op>,
    /// The text rendering mode (`Tr`); 3 is invisible text, as in an OCR layer over a scan.
    pub(crate) render_mode: i64,
    /// The stroke colour operators, the line width and the ExtGStates selected (see [`Ts`]):
    /// graphics state the text was painted with that [`TextState::ops`] doesn't restate.
    pub(super) stroke: Vec<Op>,
    pub(super) line_width: Option<f64>,
    ext_gstate: Vec<GsSelection>,
    /// The dash pattern and line cap in force (see [`Ts`]): compared, not restated.
    pub(super) dash: Dash,
    pub(super) line_cap: i64,
}

impl TextState {
    /// The state a page's content starts in (ISO 32000-2 §8.4.1, §9.3.1): what is in force on
    /// top of the page, after its content wrapped in `q`/`Q`.
    pub(crate) fn initial() -> Self {
        TextState {
            font: None,
            char_spacing: 0.0,
            word_spacing: 0.0,
            scale: 1.0,
            leading: 0.0,
            rise: 0.0,
            fill: Vec::new(),
            render_mode: 0,
            stroke: Vec::new(),
            line_width: None,
            ext_gstate: Vec::new(),
            dash: (Vec::new(), 0.0),
            line_cap: 0,
        }
    }

    pub(super) fn of(ts: &Ts) -> Self {
        TextState {
            font: ts.font.as_ref().map(|(n, _)| (String::from_utf8_lossy(n).into_owned(), ts.size)),
            char_spacing: ts.char_spacing,
            word_spacing: ts.word_spacing,
            scale: ts.scale,
            leading: ts.leading,
            rise: ts.rise,
            fill: ts.fill.clone(),
            render_mode: ts.render_mode,
            stroke: ts.stroke.clone(),
            line_width: ts.line_width,
            ext_gstate: ts.ext_gstate.clone(),
            dash: ts.dash.clone(),
            line_cap: ts.line_cap,
        }
    }

    /// Operators that change how text is painted from `current` (the state where they run) to
    /// this one: the ExtGStates, stroke colour, line width and a visible rendering mode. A
    /// rewritten paragraph is drawn before its text object, so whatever that object set before
    /// its first show (`/GS1 gs`, `1 Tr 1 0 0 RG 2 w` inside `BT`, #3508/#3509) must be stated
    /// again. Empty when nothing differs.
    ///
    /// Only fill, stroke and fill-then-stroke (`Tr` 0–2) are restated: invisible text is revealed
    /// by [`reveal_ops`] and clipping text is refused, so neither is ever drawn this way.
    ///
    /// A `gs` has no inverse, so a selection `current` has and this state doesn't stays in force:
    /// run these inside a `q`/`Q` that starts from `current`, one per state drawn.
    ///
    /// `ctm` is the CTM where they run. A soft mask is placed by the CTM its `gs` ran at
    /// (ISO 32000-2 §11.6.5.2), so one selected at another CTM is selected there and the CTM
    /// set back.
    pub(crate) fn paint_ops(&self, current: &TextState, ctm: [f64; 6]) -> Vec<Op> {
        let n = pdfcraft_content::num;
        let mut v = Vec::new();
        // The selections both share stay in force; the ones after them are selected again in order.
        let shared = self.ext_gstate.iter().zip(&current.ext_gstate).take_while(|(a, b)| a == b).count();
        for sel in self.ext_gstate.iter().skip(shared) {
            sel.push_ops(&mut v, ctm);
        }
        // A reselected ExtGState may set `/LW`, so the width (already the effective one) follows it.
        let reselected = !v.is_empty();
        if self.stroke != current.stroke {
            if self.stroke.is_empty() {
                // The initial stroke colour: black in DeviceGray.
                v.push(Op::new("G", vec![n(0.0)]));
            } else {
                v.extend(self.stroke.iter().cloned());
            }
        }
        let width = self.line_width.unwrap_or(1.0);
        if reselected || width != current.line_width.unwrap_or(1.0) {
            v.push(Op::new("w", vec![n(width)]));
        }
        if (0..=2).contains(&self.render_mode) && self.render_mode != current.render_mode {
            v.push(Op::new("Tr", vec![Object::Int(self.render_mode)]));
        }
        v
    }

    /// Operators that set this state (inside a text object).
    pub(crate) fn ops(&self) -> Vec<Op> {
        let n = pdfcraft_content::num;
        let mut v = Vec::new();
        if let Some((f, size)) = &self.font {
            v.push(Op::new("Tf", vec![Object::name(f), n(*size)]));
        }
        v.push(Op::new("Tc", vec![n(self.char_spacing)]));
        v.push(Op::new("Tw", vec![n(self.word_spacing)]));
        v.push(Op::new("Tz", vec![n(self.scale * 100.0)]));
        v.push(Op::new("TL", vec![n(self.leading)]));
        v.push(Op::new("Ts", vec![n(self.rise)]));
        v.extend(self.fill.iter().cloned());
        v
    }
}

/// What a run is drawn in beyond its text state: the optional content groups of the `/OC`
/// marked-content sequences around it, and the effective graphics state parameters (`gs`) in
/// force. A rewrite writes a paragraph in its first run's place, so runs that differ here are
/// never joined: one in a hidden layer or at another opacity would lose it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Paint {
    layers: Vec<Vec<u8>>,
    gs: Gs,
    /// The clipping paths in force; text in different clips (table cells) is never one paragraph.
    shape: Rc<Shape>,
}

/// One point of a clipping path: the byte of the operator that added it (`m`, `l`, `c`, `v`, `y`, `re`
/// as `r`), so a curve never equals line segments through the same points, and its page-space position.
type Pt = (u8, f64, f64);

/// The most points one clip shape keeps. Past this a path is left out and only the bounds keep
/// telling clips apart, so a stream that builds huge paths cannot grow every run it shows.
const MAX_SHAPE_POINTS: usize = 1024;

/// The clipping paths (`W`/`W*`) in force: their intersected page-space bounding box, and each path's
/// fill rule and points. Two shapes are the same cell only when every path agrees, since equal bounds
/// can still show different parts of a cell. Beside [`Clip`], which only decides what is visible.
#[derive(Clone, Debug, Default)]
pub(super) struct Shape {
    bounds: Option<[f64; 4]>,
    paths: Vec<(bool, Vec<Pt>)>,
    /// Whether a path isn't one upright rectangle, or was left out: the bounds then don't say what
    /// shows.
    partial: bool,
}

impl Shape {
    /// Whether all of the box `r` shows. Glyph boxes reach from the font's descent to its ascent,
    /// farther than most letters' ink, so a clip may cut a quarter of the height off either end.
    fn shows(&self, r: [f64; 4]) -> bool {
        let slack = (r[3] - r[1]).abs() / 4.0;
        !self.partial && self.bounds.is_none_or(|b| b[0] <= r[0] + slack && b[1] <= r[1] + slack && b[2] >= r[2] - slack && b[3] >= r[3] - slack)
    }
}

impl Paint {
    /// Whether text at `at` painted in this and text at `other_at` painted in `other` may be one
    /// paragraph: the same layers and transparency, and no clip that keeps them apart. Producers
    /// clip every piece of one title or paragraph with a box of its own (the cover of the Federal
    /// Reserve's 2024 report: "M", "onetary", "P", "olicy"), so clips that differ part texts only
    /// when one of them would hide the other's text, which is then drawn in the first one's clip.
    pub(super) fn joins(&self, at: [f64; 4], other: &Paint, other_at: [f64; 4]) -> bool {
        self.layers == other.layers
            && self.gs == other.gs
            && (Rc::ptr_eq(&self.shape, &other.shape) || self.shape == other.shape || (self.shape.shows(other_at) && other.shape.shows(at)))
    }
}

/// Whether a clipping path is one upright rectangle: every point on a corner of its bounds and
/// all four corners used, drawn with straight lines.
fn is_rectangle(points: &[Pt], bounds: [f64; 4]) -> bool {
    let corner = |p: &Pt| match (near(p.1, bounds[0]), near(p.1, bounds[2]), near(p.2, bounds[1]), near(p.2, bounds[3])) {
        (true, _, true, _) => Some(0u8),
        (_, true, true, _) => Some(1),
        (_, true, _, true) => Some(2),
        (true, _, _, true) => Some(3),
        _ => None,
    };
    let corners: Option<Vec<u8>> = points.iter().map(corner).collect();
    (4..=5).contains(&points.len())
        && points.iter().all(|p| matches!(p.0, b'm' | b'l' | b'r'))
        && corners.is_some_and(|c| {
            // Around the box one corner at a time, either way round, not across it.
            let steps: Vec<u8> = c.windows(2).map(|w| (4 + w[1] - w[0]) % 4).collect();
            steps.iter().all(|s| *s == 1) || steps.iter().all(|s| *s == 3)
        })
}

/// Whether two numbers are the same clip coordinate. The same clip computes the same numbers, so
/// only rounding noise is tolerated: a wider tolerance would join clips that are slivers apart.
fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

/// Whether two clipping paths have the same fill rule and the same points.
fn same_path(a: &(bool, Vec<Pt>), b: &(bool, Vec<Pt>)) -> bool {
    a.0 == b.0 && a.1.len() == b.1.len() && a.1.iter().zip(&b.1).all(|(p, q)| p.0 == q.0 && near(p.1, q.1) && near(p.2, q.2))
}

impl PartialEq for Shape {
    fn eq(&self, other: &Shape) -> bool {
        let same_bounds = match (self.bounds, other.bounds) {
            (None, None) => true,
            (Some(a), Some(b)) => a.iter().zip(&b).all(|(x, y)| near(*x, *y)),
            _ => false,
        };
        same_bounds && self.paths.len() == other.paths.len() && self.paths.iter().zip(&other.paths).all(|(a, b)| same_path(a, b))
    }
}

/// The points a path-construction operator adds, in page space.
fn path_points(op: &Op, ctm: &Matrix) -> Vec<Pt> {
    let tag = if op.op.as_slice() == b"re" { b'r' } else { op.op.first().copied().unwrap_or(0) };
    let pts: Vec<(f64, f64)> = match op.op.as_slice() {
        b"re" => match op.nums::<4>() {
            Some([x, y, w, h]) => vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h)],
            None => Vec::new(),
        },
        b"c" => op.nums::<6>().map_or_else(Vec::new, |[a, b, c, d, e, f]| vec![(a, b), (c, d), (e, f)]),
        b"v" | b"y" => op.nums::<4>().map_or_else(Vec::new, |[a, b, c, d]| vec![(a, b), (c, d)]),
        _ => op.nums::<2>().map_or_else(Vec::new, |[x, y]| vec![(x, y)]),
    };
    pts.into_iter().map(|(x, y)| ctm.apply(x, y)).map(|(x, y)| (tag, x, y)).collect()
}

/// The transparency parameters of the graphics state: what the `gs` operators have set, resolved,
/// so a repeated `gs` or two names with the same settings leave it as it was.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Gs {
    /// `ca`, the fill opacity.
    fill_alpha: f64,
    /// `CA`, the stroke opacity.
    stroke_alpha: f64,
    /// `BM`, the blend mode (`Compatible` is `Normal`).
    blend: Vec<u8>,
    /// `SMask`, when it is not `None`: the reference of an indirect soft mask, else the dictionary.
    soft_mask: Option<Object>,
}

impl Default for Gs {
    fn default() -> Self {
        Gs { fill_alpha: 1.0, stroke_alpha: 1.0, blend: b"Normal".to_vec(), soft_mask: None }
    }
}

impl Gs {
    /// The fill and the stroke opacity.
    pub(super) fn alphas(&self) -> (f64, f64) {
        (self.fill_alpha, self.stroke_alpha)
    }

    /// Applies the parameters a graphics state parameter dictionary sets; the others stay.
    fn apply(&mut self, doc: &Document, params: &Dict) {
        let num = |key: &[u8]| params.get(key).and_then(|o| doc.resolve(o).as_f64()).filter(|v| v.is_finite());
        if let Some(v) = num(b"ca") {
            self.fill_alpha = v;
        }
        if let Some(v) = num(b"CA") {
            self.stroke_alpha = v;
        }
        if let Some(bm) = params.get(b"BM").map(|o| doc.resolve(o)) {
            let first = bm
                .as_name()
                .map(<[u8]>::to_vec)
                .or_else(|| bm.as_array().and_then(|a| a.iter().find_map(|o| doc.resolve(o).as_name().map(<[u8]>::to_vec))));
            if let Some(name) = first {
                self.blend = if name == b"Compatible" { b"Normal".to_vec() } else { name };
            }
        }
        if let Some(mask) = params.get(b"SMask") {
            self.soft_mask = match (mask.as_ref(), &*doc.resolve(mask)) {
                (_, Object::Name(_)) => None,
                (Some(r), _) => Some(Object::Ref(r)),
                (None, Object::Dict(d)) => Some(Object::Dict(d.clone())),
                (None, _) => None,
            };
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Origin {
    pub(crate) tm: [f64; 6],
    /// The text line matrix there (where the next line's Td/T* starts from).
    pub(crate) tlm: [f64; 6],
    /// Text-space units → user space (the scale of the text rendering matrix's y axis).
    pub(crate) k: f64,
    /// The CTM there (current space → page space), for moving the paragraph in page space.
    pub(crate) ctm: [f64; 6],
    pub(crate) baseline: f64,
    pub(crate) x: f64,
    pub(crate) state: TextState,
    pub(crate) bt_op: usize,
    pub(crate) bt_state: TextState,
}

/// The unit x axis of a text rendering matrix in user space (`(1, 0)` when it is degenerate).
pub(super) fn direction(m: &Matrix) -> (f64, f64) {
    let (x, y) = (m.0[0], m.0[1]);
    let length = x.hypot(y);
    if length.is_finite() && length > 1e-9 { (x / length, y / length) } else { (1.0, 0.0) }
}

/// User-space point `p` as `(along, across)` a baseline running in unit direction `dir`. Upright
/// text (`dir` = `(1, 0)`) keeps its coordinates, so lines and rows of turned text are found the
/// same way (#1443).
pub(super) fn to_frame(dir: (f64, f64), p: (f64, f64)) -> (f64, f64) {
    (p.0 * dir.0 + p.1 * dir.1, p.1 * dir.0 - p.0 * dir.1)
}

/// The box covering both `[x0, y0, x1, y1]` boxes.
pub(crate) fn union(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

/// A convex part of the page, in page space: the corners of a convex polygon, in order. With fewer
/// than three corners it covers nothing.
pub(super) type Region = Vec<[f64; 2]>;

/// A clip, as the union of the convex regions it leaves visible: one for each rectangle of its
/// path. With no parts it leaves nothing visible.
pub(super) type Clip = Vec<Region>;

/// The most corners a clip region keeps. Each intersection with a four-cornered clip can add
/// corners, so past this a region becomes its bounding box: still all it held, and a stream that
/// sets clip after clip stays bounded.
/// How wide a horizontal gap between two shows, in ems of the text's size, reads as a word space:
/// TeX shrinks a word gap of a Times-like font to 0.17 em in a tight row, and its kerns stay
/// within a tenth of an em.
pub(super) const WORD_GAP: f64 = 0.15;

const MAX_REGION_CORNERS: usize = 32;

/// The most parts a clip keeps. Clips intersect part by part, so past this its parts become one,
/// the box around them: still all they held, and the work stays bounded.
const MAX_CLIP_PARTS: usize = 16;

/// `r` (`[x0, y0, x1, y1]`, either way round) under `m`, keeping its shape when `m` turns or
/// skews it. A rectangle of no area is a region that covers nothing, however thin a rectangle
/// with area is; `None` when a corner, or its measure, is not finite.
pub(super) fn region(m: &Matrix, r: [f64; 4]) -> Option<Region> {
    let corners: Region = [(r[0], r[1]), (r[2], r[1]), (r[2], r[3]), (r[0], r[3])]
        .into_iter()
        .map(|(x, y)| {
            let (x, y) = m.apply(x, y);
            [x, y]
        })
        .collect();
    let finite = corners.iter().flatten().all(|v| v.is_finite()) && twice_area(&corners).is_finite() && perimeter(&corners).is_finite();
    finite.then(|| if encloses_area(&corners) { corners } else { Vec::new() })
}

/// The polygon's signed area, doubled: positive when its corners run anticlockwise (y up).
/// Measured from its first corner, so that far from the origin it keeps its precision.
fn twice_area(p: &[[f64; 2]]) -> f64 {
    let Some(o) = p.first() else { return 0.0 };
    p.iter().zip(p.iter().cycle().skip(1)).map(|(a, b)| (a[0] - o[0]) * (b[1] - o[1]) - (b[0] - o[0]) * (a[1] - o[1])).sum()
}

fn perimeter(p: &[[f64; 2]]) -> f64 {
    p.iter().zip(p.iter().cycle().skip(1)).map(|(a, b)| (b[0] - a[0]).hypot(b[1] - a[1])).sum()
}

/// Whether the polygon encloses any area: its area against the square of its perimeter, so the
/// answer is the same at any scale and a thin box still has one.
fn encloses_area(p: &[[f64; 2]]) -> bool {
    let around = perimeter(p);
    p.len() >= 3 && twice_area(p).abs() > 1e-12 * around * around
}

/// The four corners of the box around `points`.
fn bounding<'a>(points: impl Iterator<Item = &'a [f64; 2]>) -> Region {
    let b = points.fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]);
    vec![[b[0], b[1]], [b[2], b[1]], [b[2], b[3]], [b[0], b[3]]]
}

/// The part of `a` inside `b`, both convex (Sutherland-Hodgman: `a` cut by each edge of `b`). Clips
/// in force intersect, so text shows only where all of them let it through. Regions that share no
/// area (apart, or meeting only along an edge) leave an empty one, as does an empty `a` or `b`.
pub(super) fn intersect(a: &Region, b: &Region) -> Region {
    if a.len() < 3 || b.len() < 3 {
        return Vec::new();
    }
    let turn = twice_area(b).signum();
    let mut out = a.clone();
    for (p, q) in b.iter().zip(b.iter().cycle().skip(1)) {
        // Positive on the side of the edge `p` → `q` that `b` lies on.
        let inside = |v: &[f64; 2]| turn * ((q[0] - p[0]) * (v[1] - p[1]) - (q[1] - p[1]) * (v[0] - p[0]));
        let cut = std::mem::take(&mut out);
        for (s, e) in cut.iter().zip(cut.iter().cycle().skip(1)) {
            let (ds, de) = (inside(s), inside(e));
            if ds >= 0.0 {
                out.push(*s);
            }
            // The edge crosses the line: `ds - de` is not zero, as one is negative and one is not.
            if (ds >= 0.0) != (de >= 0.0) {
                let t = ds / (ds - de);
                out.push([s[0] + t * (e[0] - s[0]), s[1] + t * (e[1] - s[1])]);
            }
        }
    }
    if !encloses_area(&out) {
        return Vec::new();
    }
    if out.len() > MAX_REGION_CORNERS {
        out = bounding(out.iter());
    }
    out
}

/// The clip that leaves visible only what both `a` and `b` do: each part of one intersected with
/// each part of the other.
pub(super) fn clip_within(a: &Clip, b: &Clip) -> Clip {
    let mut out: Clip = a.iter().flat_map(|p| b.iter().map(move |q| intersect(p, q))).filter(|r| !r.is_empty()).collect();
    if out.len() > MAX_CLIP_PARTS {
        out = vec![bounding(out.iter().flatten())];
    }
    out
}

/// Whether the box `r` shows through `clip`: through any of its parts.
pub(super) fn clip_shows(r: [f64; 4], clip: &Clip) -> bool {
    clip.iter().any(|part| shows(r, part))
}

/// Whether the box `r` (`[x0, y0, x1, y1]`) and `region` share some area, by the separating axis
/// test: two convex shapes are apart exactly when their shadows on some axis, one of the box's or
/// a normal of one of the region's edges, do not overlap. Touching is not sharing.
pub(super) fn shows(r: [f64; 4], region: &Region) -> bool {
    if region.len() < 3 {
        return false;
    }
    let corners = [[r[0], r[1]], [r[2], r[1]], [r[2], r[3]], [r[0], r[3]]];
    let apart = |axis: [f64; 2]| {
        let shadow = |points: &[[f64; 2]]| {
            points.iter().map(|p| p[0] * axis[0] + p[1] * axis[1]).fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| (lo.min(v), hi.max(v)))
        };
        let ((a0, a1), (b0, b1)) = (shadow(&corners), shadow(region));
        a1 <= b0 || b1 <= a0
    };
    // An edge of no length (two corners in one place) has no normal to test.
    let normals = region.iter().zip(region.iter().cycle().skip(1)).map(|(p, q)| [p[1] - q[1], q[0] - p[0]]).filter(|n| n[0] != 0.0 || n[1] != 0.0);
    !([[1.0, 0.0], [0.0, 1.0]].into_iter().chain(normals).any(apart))
}

#[derive(Clone)]
pub(super) struct Ts {
    pub(super) ctm: Matrix,
    /// The shapes of the clipping paths in force, which keep text of different table cells apart.
    pub(super) shape: Rc<Shape>,
    /// The clip in force, if any, as what it leaves visible: the intersection of every
    /// rectangular content-stream clip (`re` `W`/`W*` `n`, ISO 32000-2 §8.5.4) and every enclosing
    /// form's `/BBox` ([`super::lines`]), each in the shape its matrix gives it. `q`/`Q` save and
    /// restore it along with the rest of `Ts`.
    pub(super) clip: Option<Clip>,
    /// The operators that set the current fill colour (`g`, `rg`, `k`, or `cs` + `sc`/`scn`).
    pub(super) fill: Vec<Op>,
    pub(super) font: Option<(Vec<u8>, Rc<Metrics>)>,
    /// The Japanese or Hebrew fallback face the font subsets, when the font is one (see [`is_type3_fallback`]).
    pub(super) face: Option<String>,
    /// How wide the font draws the plain letters (see [`letter_widths`]).
    pub(super) letters: LetterWidths,
    pub(super) size: f64,
    pub(super) char_spacing: f64,
    pub(super) word_spacing: f64,
    pub(super) scale: f64,
    pub(super) leading: f64,
    pub(super) rise: f64,
    pub(super) render_mode: i64,
    /// The transparency parameters the `gs` operators have set so far (see [`Paint`]).
    pub(super) gs: Gs,
    /// The font's vertical advance per unit of font size (`/DW2`'s w1, normally −1) when its
    /// CMap writes vertically (`WMode 1`, §9.7.4.3): each glyph then moves the pen down, not right.
    pub(super) vertical: Option<f64>,
    /// Why the font's writing mode couldn't be read (a broken or cyclic CMap). Its text is then
    /// listed as horizontal, but the lines in it are refused for editing.
    pub(super) unreadable: Option<Rc<str>>,
    /// The operators that set the current stroke colour (`G`, `RG`, `K`, or `CS` + `SC`/`SCN`).
    pub(super) stroke: Vec<Op>,
    /// The line width a `w` or an ExtGState's `/LW` set (`None`: the initial 1.0).
    pub(super) line_width: Option<f64>,
    /// The ExtGState resources selected with `gs`, oldest first (see [`select_gs`]).
    pub(super) ext_gstate: Vec<GsSelection>,
    /// The dash pattern a `d` or an ExtGState's `/D` set (initially solid: `[] 0`).
    pub(super) dash: Dash,
    /// The line cap a `J` or an ExtGState's `/LC` set (initially 0, butt).
    pub(super) line_cap: i64,
}

/// A dash pattern (ISO 32000-2 §8.4.3.6): the dash array and the phase.
type Dash = (Vec<f64>, f64);

/// The most dash array entries a pattern keeps; a longer one is ignored, as is a malformed one.
const MAX_DASH: usize = 32;

/// The dash pattern `array phase`, as `d` takes it and an ExtGState's `/D` holds it.
fn dash_pattern(doc: &Document, array: Option<&Object>, phase: Option<&Object>) -> Option<Dash> {
    let array = doc.resolve(array?);
    let items = array.as_array().filter(|a| a.len() <= MAX_DASH)?;
    let finite = |o: &Object| doc.resolve(o).as_f64().filter(|v| v.is_finite());
    Some((items.iter().map(finite).collect::<Option<Vec<_>>>()?, finite(phase?)?))
}

/// A line cap style, as `J` takes it and an ExtGState's `/LC` holds it: 0, 1 or 2.
fn line_cap(doc: &Document, cap: Option<&Object>) -> Option<i64> {
    doc.resolve(cap?).as_int().filter(|c| (0..=2).contains(c))
}

/// The most `gs` selections a state remembers. Repeating a selection moves it to the end, so
/// this bounds the distinct ExtGStates in force, not the operators a hostile stream repeats.
const MAX_GS: usize = 32;

/// Record `gs /name` in `list`. A `gs` sets every parameter its dictionary names to an absolute
/// value, so a later selection of the same dictionary overrides the earlier one completely: the
/// earlier entry goes, which keeps replaying the list equivalent to replaying the stream.
fn select_gs(list: &mut Vec<GsSelection>, name: &[u8], anchor: Option<[f64; 6]>) {
    list.retain(|s| s.name != name);
    if list.len() >= MAX_GS {
        list.remove(0);
    }
    list.push(GsSelection { name: name.to_vec(), anchor });
}

/// One `gs` selection: the ExtGState's resource name, and the CTM it ran at when the dictionary
/// has a soft mask, which that CTM places (ISO 32000-2 §11.6.5.2).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GsSelection {
    name: Vec<u8>,
    anchor: Option<[f64; 6]>,
}

impl GsSelection {
    /// Select this ExtGState from where the CTM is `ctm`: at its anchor, then back to `ctm`. Both
    /// moves need an invertible matrix; without one it is selected where it runs.
    fn push_ops(&self, v: &mut Vec<Op>, ctm: [f64; 6]) {
        let gs = Op::new("gs", vec![Object::Name(self.name.clone())]);
        let moves = self.anchor.filter(|a| *a != ctm).and_then(|a| {
            let (anchor, here) = (Matrix(a), Matrix(ctm));
            Some((anchor.then(&here.invert()?), here.then(&anchor.invert()?)))
        });
        let Some((to, back)) = moves else {
            v.push(gs);
            return;
        };
        let cm = |m: Matrix| Op::new("cm", m.0.iter().map(|x| pdfcraft_content::num(*x)).collect());
        v.extend([cm(to), gs, cm(back)]);
    }
}

/// The text-showing operators of one stream with their text, font, box and baseline.
pub(super) struct Shown {
    pub(super) op: usize,
    /// One of the parts a `TJ` that jumps back along its line was split into ([`jump_parts`]).
    pub(super) jumped: bool,
    /// Where the operator starts, when it is read in parts ([`jump_parts`]) and this is one of them.
    pub(super) starts: Option<Matrix>,
    pub(super) extra_ops: Vec<usize>,
    /// Encoded glyphs, not bytes or Unicode characters (a ligature can represent several).
    pub(super) glyph_count: usize,
    /// Advance in text space, including spacing and TJ adjustments.
    pub(super) advance: f64,
    /// The width in user space its glyphs and drawn text state give (see [`drawn_state`]), with
    /// the TJ numbers that read as word gaps but not the kerning ones: what laying the same text
    /// out again in the same font and state takes. `None` when it can't be told (an
    /// `/ActualText` span stands for other glyphs; vertical text).
    pub(super) natural: Option<f64>,
    pub(super) tracking: f64,
    /// The text matrix where it starts (text space), and the state there and at its `BT`.
    pub(super) tm: Matrix,
    pub(super) tlm: Matrix,
    pub(super) state: Ts,
    pub(super) bt_op: usize,
    pub(super) bt_state: Ts,
    pub(super) text: String,
    pub(super) rect: [f64; 4],
    /// Its box along and across its baseline (see [`TextLine::frame`]).
    pub(super) frame: [f64; 4],
    /// The boxes of its words (see [`TextLine::ink`]).
    pub(super) ink: Vec<[f64; 4]>,
    /// Where each character of `text` starts (see [`TextLine::char_x`]).
    pub(super) char_x: Vec<f64>,
    /// The code each character of `text` was drawn with (see [`TextLine::char_code`]).
    pub(super) char_code: Vec<u32>,
    pub(super) baseline: f64,
    pub(super) start_x: f64,
    end_x: f64,
    end_y: f64,
    pub(super) bt: usize,
    pub(super) font: Vec<u8>,
    pub(super) base_font: String,
    pub(super) face: Option<String>,
    pub(super) letters: LetterWidths,
    pub(super) size: f64,
    pub(super) bold: bool,
    pub(super) italic: bool,
    pub(super) visual_order: bool,
    pub(super) decodable: bool,
    pub(super) scope: Option<usize>,
    pub(super) paint: Paint,
    /// The filled panels it stands on.
    pub(super) containers: Vec<usize>,
    pub(super) logical_order: bool,
    pub(super) actual_text: bool,
    /// Set when a `/PCSoft` or `/PCHard` marker was seen since the previous text line.
    pub(super) soft_break: bool,
    pub(super) hard_break: bool,
    /// The `/N` a `/PCSoft` marker carried: how many separator characters the wrap consumed (0
    /// for a Chinese/Japanese word split). Meaningless unless `soft_break` is set; 1 for a
    /// `/PCSoft` with no `/N` (a file saved before this was tracked, or by another writer),
    /// matching the single space a rejoin always used before #2529.
    pub(super) soft_gap: usize,
    /// The number of the paragraph this run opens a row of (`/PCPara`, see [`super::ids`]).
    pub(super) para: Option<u64>,
    /// The settings of that paragraph, where the marker says them ([`super::settings`]).
    pub(super) settings: Option<super::ParagraphSettings>,
    /// Empty rows a rewrite wrote after this run (`/PCBlank`).
    pub(super) blank_after: usize,
    /// One of those marked `/Hang 1`: see [`TextLine::blank_hang`].
    pub(super) blank_hang: bool,
    /// The room `/Gap` says that last empty row has besides its row: see [`TextLine::blank_gap`].
    pub(super) blank_gap: f64,
    /// The operators of the underlines and strikethrough lines that are this run's, and whether it
    /// has each (see [`super::decor`]).
    pub(super) rules: Vec<usize>,
    pub(super) underline: bool,
    pub(super) strikethrough: bool,
    pub(super) script: TextScript,
    /// The colour drawn behind it (see [`super::decor::Highlight`]); its box is in `rules`.
    pub(super) highlight: Option<super::decor::Highlight>,
}

impl Shown {
    /// The unit direction of its baseline, where it starts and ends along it, and the baseline's
    /// offset across it (for upright text: the user-space x, x and y). A vertical run goes along
    /// its column instead, the way the pen moves: for upright text down, with the column's x
    /// across.
    pub(super) fn span(&self) -> ((f64, f64), f64, f64, f64) {
        let m = self.tm.then(&self.state.ctm);
        let dir = match self.state.vertical {
            Some(w1) => direction(&Matrix([m.0[2] * w1.signum(), m.0[3] * w1.signum(), 0.0, 0.0, 0.0, 0.0])),
            None => direction(&m),
        };
        let (start, across) = to_frame(dir, (self.start_x, self.baseline));
        (dir, start, to_frame(dir, (self.end_x, self.end_y)).0, across)
    }
}

/// Where the previous run of a line ended: its text object, baseline direction, offset across
/// the baseline, end along it and size.
#[derive(Clone, Copy)]
pub(super) struct Pen {
    pub(super) bt: usize,
    dir: (f64, f64),
    across: f64,
    end: f64,
    pub(super) size: f64,
    vertical: bool,
}

impl Pen {
    pub(super) fn after(s: &Shown) -> Self {
        let (dir, _, end, across) = s.span();
        Pen { bt: s.bt, dir, across, end, size: s.size.max(1.0), vertical: s.state.vertical.is_some() }
    }

    /// Whether `s` could continue the same line on geometry alone: on the same baseline, starting
    /// at most a word gap (`reach` sizes) after it. Also the gap along the baseline.
    pub(super) fn continues(&self, s: &Shown, reach: f64) -> (bool, f64) {
        let (dir, start, _, across) = s.span();
        let gap = start - self.end;
        let same_dir = (dir.0 - self.dir.0).abs() < 1e-3 && (dir.1 - self.dir.1).abs() < 1e-3;
        // A column continues a column (along which the pen moves), a baseline a baseline.
        let same_dir = same_dir && self.vertical == s.state.vertical.is_some();
        (same_dir && (across - self.across).abs() < self.size * 0.3 && gap > -self.size && gap < self.size * reach, gap)
    }
}

/// Use the lower third of letter gaps, not word gaps. A pair of isolated labels is not
/// evidence of tracking; unadjusted neighbours inside a string contribute zero too.
/// The tracking a run of glyphs was set with: the lower third of its gaps, when that is at
/// most half an em (`limit`). A wider "tracking" is word or cell spacing between one-glyph
/// words (`a b c`, a column of digits or Y/N ticks), which must keep its spaces.
fn typical_tracking(gaps: &mut [f64], limit: f64) -> f64 {
    if gaps.len() < 3 {
        return 0.0;
    }
    let at = gaps.len() / 3;
    gaps.select_nth_unstable_by(at, f64::total_cmp);
    gaps.get(at).copied().filter(|n| n.is_finite() && *n <= limit).unwrap_or(0.0).max(0.0)
}

/// The TJ adjustment a run's letters are set with. Negative (letters pulled together) only
/// to take back a positive character spacing `char_spacing` (text space, already scaled):
/// then the junctions with nothing taken back are the word gaps (#Dokuman).
fn tj_tracking(pieces: &[Object], metrics: &Metrics, size: f64, scale: f64, char_spacing: f64) -> f64 {
    let mut gaps = Vec::new();
    let mut previous = false;
    let mut gap = 0.0;
    for piece in pieces {
        if let Object::String(s) = piece {
            for (code, len) in metrics.codes(&s.bytes) {
                let blank = metrics.is_space(code, len) || metrics.text_of(code).is_some_and(|t| !t.is_empty() && t.chars().all(char::is_whitespace));
                if previous && !blank {
                    gaps.push(gap);
                }
                previous = !blank;
                gap = 0.0;
            }
        } else if let Some(n) = piece.as_f64() {
            gap += -n / 1000.0 * size * scale;
        }
    }
    let limit = size * scale.abs() * 0.5;
    let spacing = char_spacing.abs();
    if spacing > 0.0 && char_spacing.signum() == scale.signum() {
        let at = gaps.len() / 3;
        if gaps.len() >= 3 {
            gaps.select_nth_unstable_by(at, f64::total_cmp);
            if let Some(n) = gaps.get(at).copied().filter(|n| n.is_finite() && *n < 0.0) {
                return n.max(-spacing);
            }
        }
    }
    typical_tracking(&mut gaps, limit)
}

/// A junction with no TJ number between two letters of a run whose tracking takes back more than
/// a space's worth of character spacing: there the spacing is a word gap (Berkshire's 2022
/// letter). Adds the space to `text` and says so.
fn unmarked_word_gap(text: &mut String, tracking: f64, em: f64) -> bool {
    if -tracking <= em.abs() * 0.2 {
        return false;
    }
    if !text.ends_with(' ') {
        text.push(' ');
    }
    true
}

/// Whether a space glyph (`blank`, `width` wide) is cancelled by the TJ number before it, which
/// took the pen back `back` (`em`: the size): within two hundredths of an em.
fn cancelled_space(blank: bool, width: f64, back: f64, em: f64) -> bool {
    blank && back > 0.0 && (width - back).abs() <= 0.02 * em
}

/// The text of one glyph: without its leading space when `no_space` (it was a gap's or a cancelled one), and a glyph a
/// font's map reads as a space and a mark (" .") as the mark alone.
fn glyph_text(shown: &str, blank: bool, no_space: bool) -> &str {
    if no_space {
        shown.strip_prefix(' ').unwrap_or(shown)
    } else if !blank && shown.len() > 1 && shown.starts_with(' ') && shown.trim_start().chars().all(|c| c.is_ascii_punctuation()) {
        shown.trim_start()
    } else {
        shown
    }
}

/// The state a run is drawn with. A run whose TJ numbers take back its character spacing is drawn
/// with only what is left: rewriting it with the full `Tc` would letter-space it.
fn drawn_state(ts: &Ts, tracking: f64) -> Ts {
    let mut state = ts.clone();
    if tracking < 0.0 && ts.scale != 0.0 {
        state.char_spacing += tracking / ts.scale;
    }
    state
}

fn positioned_tracking(shown: &mut [Shown]) {
    let mut start = 0;
    while start < shown.len() {
        let mut end = start.saturating_add(1);
        while let (Some(prev), Some(next)) = (shown.get(end.saturating_sub(1)), shown.get(end)) {
            if prev.glyph_count != 1
                || next.glyph_count != 1
                || prev.font != next.font
                || prev.scope != next.scope
                || (prev.size - next.size).abs() > 0.01
                || prev.state.char_spacing != next.state.char_spacing
                || prev.state.scale != next.state.scale
                || !Pen::after(prev).continues(next, 1.5).0
            {
                break;
            }
            end = end.saturating_add(1);
        }
        if let Some(run) = shown.get_mut(start..end) {
            let mut gaps: Vec<f64> = run
                .windows(2)
                .filter_map(|pair| {
                    let [prev, next] = pair else { return None };
                    (!prev.text.trim().is_empty() && !next.text.trim().is_empty()).then(|| Pen::after(prev).continues(next, 0.0).1)
                })
                .collect();
            let limit = run.first().map_or(0.0, |s| s.size * s.state.scale.abs() * 0.5);
            let tracking = typical_tracking(&mut gaps, limit);
            for s in run.iter_mut().skip(1) {
                s.tracking = tracking;
            }
        }
        start = end;
    }
}

/// The graphics state carried from one of a page's content streams to the next: the streams
/// are one stream in pieces (§7.8.2), so a `cm` (AutoCAD scales the whole page in the first
/// stream), an unbalanced `q`, the font and the colour still apply in the streams after it.
pub(super) struct Carry {
    pub(super) ts: Ts,
    /// Each saved state with the text and text line matrices: inside a text object `q`/`Q`
    /// save and restore them too (ISO 32000-2 §9.4.1, as corrected by the PDF Association's
    /// errata, issue 368), as the renderer does.
    pub(super) stack: Vec<(Ts, Matrix, Matrix)>,
    pub(super) marked: Vec<Option<usize>>,
    /// For each open marked-content sequence, its optional content group when it is `/OC`.
    pub(super) layers: Vec<Option<Vec<u8>>>,
    /// Bytes of glyph text the rest of the page may still produce (see [`MAX_PAGE_TEXT`]).
    pub(super) text_left: usize,
    /// Whether the last run ended in a space read from a gap, with the next operator a `Tj` or
    /// `TJ` that may start with the space glyph that gap widened.
    pub(super) gap_space: bool,
    /// The paragraph each marked-content identifier of the page is part of, from the structure
    /// tree ([`super::structure::paragraph_scopes`]); empty when nobody read it.
    pub(super) scopes: std::sync::Arc<HashMap<i64, usize>>,
    /// The page's filled panels, also those its forms draw.
    pub(super) containers: Rc<super::containers::Containers>,
    /// Where the content being read stands in the page's drawing order: the `Do` operators from the
    /// page down to it.
    pub(super) at: Vec<usize>,
    /// The `TJ` operators to read in parts, split at every jump forward: other operators draw the
    /// text that stands in those gaps ([`filled_jumps`]).
    pub(super) in_parts: HashSet<usize>,
}

/// The most glyph text one page's extraction produces, in bytes. A ToUnicode destination is
/// copied for every glyph showing its code, so a small page can otherwise expand into gigabytes;
/// real pages hold far less (a whole novel is about 1 MB).
const MAX_PAGE_TEXT: usize = 16 << 20;

impl Carry {
    pub(super) fn new() -> Self {
        let ts = Ts {
            ctm: Matrix::IDENTITY,
            clip: None,
            shape: Rc::default(),
            fill: Vec::new(),
            font: None,
            face: None,
            letters: LetterWidths::default(),
            size: 0.0,
            char_spacing: 0.0,
            word_spacing: 0.0,
            scale: 1.0,
            leading: 0.0,
            rise: 0.0,
            render_mode: 0,
            gs: Gs::default(),
            vertical: None,
            unreadable: None,
            stroke: Vec::new(),
            line_width: None,
            ext_gstate: Vec::new(),
            dash: (Vec::new(), 0.0),
            line_cap: 0,
        };
        Carry {
            ts,
            stack: Vec::new(),
            marked: Vec::new(),
            layers: Vec::new(),
            text_left: MAX_PAGE_TEXT,
            gap_space: false,
            scopes: std::sync::Arc::default(),
            containers: Rc::default(),
            at: Vec::new(),
            in_parts: HashSet::new(),
        }
    }
}

/// A font resource's metrics, fallback face and vertical advance (see [`Ts`]), read once per page.
/// The advance is an error message when the font's writing mode can't be read.
type CachedFont = (Rc<Metrics>, Option<String>, Result<Option<f64>, String>, LetterWidths);

thread_local! {
    /// The fonts of the pages read last.
    static FONTS: std::cell::RefCell<Vec<super::held::FontEntry<CachedFont>>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
thread_local! {
    /// Font metrics built by [`interpret`] on this thread, for the test that keeps font aliases
    /// sharing one set.
    pub(crate) static METRICS_BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A `Do` met while interpreting: its operator index, XObject name and the state there.
type Invocation = (usize, Vec<u8>, Ts);

#[derive(Default)]
struct MarkedContent {
    /// See [`Carry::scopes`].
    scopes: std::sync::Arc<HashMap<i64, usize>>,
    regions: Vec<Option<usize>>,
    layers: Vec<Option<Vec<u8>>>,
    actual_text: Vec<Option<(usize, usize, String)>>,
    /// What each open sequence says of its text: superscript, subscript or neither.
    scripts: Vec<TextScript>,
}

/// Whether the marked-content operator `op` opens a paragraph's, a heading's, a list item's or a
/// table cell's region.
pub(crate) fn opens_region(op: &Op) -> bool {
    matches!(op.name(0), Some(b"P" | b"H" | b"H1" | b"H2" | b"H3" | b"H4" | b"H5" | b"H6" | b"LI" | b"TD" | b"TH"))
}

impl MarkedContent {
    fn begin(&mut self, doc: &Document, op: &Op, index: usize, logical_text: Option<&Dict>, shown_count: usize) {
        // Marked text paragraphs/headings are authoritative boundaries. Ignore artifacts and
        // inner spans, which inherit their enclosing region.
        let region = opens_region(op);
        // The structure tree says which paragraph a tagged sequence is part of: one paragraph's
        // words may each be tagged `/P` in the content and still be spans of one `/P` element.
        let mcid = || {
            let list = match op.operands.get(1) {
                Some(Object::Name(name)) => logical_text.and_then(|properties| properties.get(name)).and_then(|object| doc.dict(object)),
                other => other.and_then(Object::as_dict).cloned(),
            };
            list.and_then(|dict| dict.get(b"MCID").and_then(Object::as_int))
        };
        // Another tag with one (a `/Span`, a `/HyphenSpan` around the hyphen of a split word) outside
        // any region is in its paragraph too.
        let structured = if self.scopes.is_empty() { None } else { mcid().and_then(|id| self.scopes.get(&id).copied()) };
        let enclosing = self.regions.last().copied().flatten();
        self.regions.push(if region { structured.or(Some(index)) } else { enclosing.or(structured) });
        self.scripts.push(super::decor::marked_script(op.name(0)).or(self.scripts.last().copied()).unwrap_or_default());
        // A layer named in the resources is told apart by its name, an inline one by where it opens.
        let layer = op.is("BDC") && op.name(0) == Some(b"OC".as_slice());
        self.layers
            .push(layer.then(|| op.operands.get(1).and_then(Object::as_name).map_or_else(|| format!("@{index}").into_bytes(), <[u8]>::to_vec)));
        // The property list is inline or named in the resources' /Properties (§14.6.2).
        let list = logical_text.and_then(|properties| match op.operands.get(1) {
            Some(Object::Name(name)) => properties.get(name).and_then(|object| doc.dict(object)),
            other => other.and_then(Object::as_dict).cloned(),
        });
        let logical = list.as_ref().and_then(|dict| dict.get(b"ActualText")).and_then(|value| match value {
            Object::String(value) if value.bytes.len() <= 4_000_000 => Some(value.to_text()),
            _ => None,
        });
        self.actual_text.push(logical.map(|text| (shown_count, index, text)));
    }

    fn end(&mut self, index: usize, shown: &mut Vec<Shown>) {
        self.regions.pop();
        self.scripts.pop();
        self.layers.pop();
        if let Some(Some((start, open, logical))) = self.actual_text.pop() {
            let tail = shown.split_off(start.min(shown.len()));
            // Spaces alone may stand on a gap that paints nothing: this engine writes the spaces a
            // gap can't tell that way (see `source_show`).
            let spaces_on_a_gap = !tail.is_empty() && !logical.is_empty() && logical.chars().all(|c| c == ' ');
            if tail.iter().any(|s| s.glyph_count > 0) || spaces_on_a_gap {
                // A span that only says which case its letters read in (InDesign's small capitals:
                // the capital's glyph, read as the small letter) has one glyph for each character:
                // those keep their codes and places, so a rewrite draws them with the same glyphs.
                let glyphs: String = tail.iter().map(|s| s.text.as_str()).collect();
                // The span may spell the very letters its glyphs show with their accents apart
                // (InDesign: the glyph "ü" said to read "u" and U+0308). That says nothing new,
                // and a loose accent has no glyph in the font: a rewrite took one from another
                // font, or refused the paragraph (Dokuman). Or it leaves the accent out (the glyph
                // "İ" said to read "I"), and a rewrite lost the dot.
                let logical = if pdfcraft_fonts::pdf::respells(&glyphs, &logical) { glyphs.clone() } else { logical };
                let recased = glyphs.chars().count() == logical.chars().count()
                    && glyphs.chars().zip(logical.chars()).all(|(g, l)| g.is_alphabetic() && g.to_lowercase().eq(l.to_lowercase()));
                let codes: Vec<u32> = tail.iter().flat_map(|s| s.char_code.iter().copied()).collect();
                let places: Vec<f64> = tail.iter().flat_map(|s| s.char_x.iter().copied()).collect();
                // What the span's own glyphs lay out, with the gaps between its pieces: its text
                // is another, but a rewrite fits letters to the width its glyphs had (measured
                // from the replacement text instead, a hyphen before a small capital's span drew
                // at twice its width, Dokuman).
                let natural = tail.iter().map(|s| s.natural).sum::<Option<f64>>().map(|glyphs| {
                    glyphs + tail.iter().zip(tail.iter().skip(1)).map(|(a, b)| b.start_x - a.end_x).filter(|gap| gap.is_finite()).sum::<f64>()
                });
                let mut items = tail.into_iter();
                if let Some(mut first) = items.next() {
                    for item in items {
                        first.glyph_count = first.glyph_count.saturating_add(item.glyph_count);
                        first.extra_ops.push(item.op);
                        first.extra_ops.extend(item.extra_ops);
                        first.rect = [
                            first.rect[0].min(item.rect[0]),
                            first.rect[1].min(item.rect[1]),
                            first.rect[2].max(item.rect[2]),
                            first.rect[3].max(item.rect[3]),
                        ];
                        first.frame = union(first.frame, item.frame);
                        first.ink.extend(item.ink);
                    }
                    first.extra_ops.extend([open, index]);
                    // Only right-to-left ActualText is already in typing order and must stay out of
                    // bidi recovery. Word and Chrome also wrap Latin ligatures mid-word.
                    first.logical_order = logical.chars().any(crate::bidi::is_rtl);
                    first.actual_text = true;
                    // One character, or spaces only, starts where the span does; the letters of a
                    // longer span (a ligature) have no place of their own.
                    let n = logical.chars().count();
                    first.char_x = if recased && places.len() == n {
                        places
                    } else if n == 1 || logical.chars().all(char::is_whitespace) {
                        vec![first.rect[0]; n]
                    } else {
                        Vec::new()
                    };
                    // The replacement's characters are not the glyphs': none has a code, but for
                    // the letters of a span that only tells their case. The characters around
                    // the span keep theirs (InDesign draws each space in one).
                    first.char_code = if recased && codes.len() == n { codes } else { vec![NO_CODE; n] };
                    first.text = logical;
                    first.start_x = first.rect[0];
                    first.end_x = first.rect[2];
                    first.end_y = first.baseline;
                    first.advance = (first.end_x - first.start_x) / first.tm.then(&first.state.ctm).0[0].abs().max(1e-6);
                    first.natural = natural.filter(|w| w.is_finite() && *w > 0.0);
                    shown.push(first);
                }
            }
        }
    }
}

struct TextRunState<'a> {
    ts: &'a mut Ts,
    tm: &'a mut Matrix,
    tlm: &'a mut Matrix,
    at_bt: &'a (usize, Ts),
    bt: usize,
    marked: &'a MarkedContent,
    carry: &'a mut Carry,
    out: &'a mut Vec<Shown>,
    soft_break: bool,
    hard_break: bool,
    soft_gap: usize,
    para: Option<super::ids::Label>,
}

/// The code each character of `text` was drawn with, from those read with it: none when they
/// are not one for each character.
fn user_char_codes(codes: Vec<u32>, text: &str) -> Vec<u32> {
    if codes.len() == text.chars().count() { codes } else { Vec::new() }
}

/// In [`TextLine::char_code`]: a character no glyph drew (a space read from a gap).
pub(crate) const NO_CODE: u32 = u32::MAX;

/// Where each character of `text` starts on the page, from its starts `xs` along the run (text
/// space): upright, unturned runs only, as elsewhere a character's start is no single x.
fn user_char_x(xs: &[f64], text: &str, vertical: bool, trm: &Matrix, rise: f64) -> Vec<f64> {
    let upright = !vertical && trm.0[1].abs() < 1e-9 && trm.0[2].abs() < 1e-9 && trm.0[0] > 0.0;
    if upright && xs.len() == text.chars().count() { xs.iter().map(|x| trm.apply(*x, rise).0).collect() } else { Vec::new() }
}

/// Whether a font's name says every glyph is as wide as the others (a code listing's font).
pub(super) fn is_typewriter(base_font: &str) -> bool {
    let name = base_font.to_ascii_lowercase();
    ["mono", "courier", "typewriter", "cmtt", "consol", "lucidacon"].iter().any(|n| name.contains(n))
}

/// How many spaces a gap of `gap` stands for: one, except in a typewriter font, where it is as
/// many glyphs of `advance` as it holds.
fn gap_spaces(typewriter: bool, gap: f64, advance: f64) -> usize {
    if typewriter && advance > 0.0 { (gap / advance).round().clamp(1.0, 200.0) as usize } else { 1 }
}

/// Puts the parts of a `TJ` that jumped back along its line (see [`jump_parts`]) and the runs of
/// other operators that stand among them on the line (a link's words, drawn between the parts) in
/// the order they read: by where they start along the baseline.
fn reading_order(out: &mut [Shown]) {
    let mut i = 0;
    while i < out.len() {
        if !out[i].jumped {
            i += 1;
            continue;
        }
        let first = i;
        let (dir, _, _, across) = out[first].span();
        let size = out[first].size.abs().max(1.0);
        let (mut least, mut most) = (f64::MAX, f64::MIN);
        let mut end = first;
        while end < out.len() {
            let (d, start, stop, a) = out[end].span();
            let part = out[end].jumped && out[end].op == out[first].op;
            let among = (d.0 - dir.0).abs() < 1e-3 && (d.1 - dir.1).abs() < 1e-3 && (a - across).abs() < size * 0.3 && start <= most + size * 0.5;
            if !(part || (end > first && among && out[end].state.vertical.is_none())) {
                break;
            }
            least = least.min(start.min(stop));
            most = most.max(start.max(stop));
            end += 1;
        }
        out[first..end].sort_by(|a, b| a.span().1.total_cmp(&b.span().1));
        i = end;
    }
}

/// Puts a run drawn apart from the row it stands in (a link's words, drawn after the paragraph, or
/// before or after the page's other text, in their own colour) where it reads: between the two runs of
/// that row that leave a gap for it, one after the other in the stream, the first ending where
/// it starts, with the runs right after it that stand in that gap too. Several runs in one gap go
/// in one by one. Runs of spaces only don't count: a page
/// that draws a row's spaces first and its words after them reads right as it is.
fn fill_line_gaps(out: &mut Vec<Shown>) {
    let mut spans: Vec<_> = out.iter().map(|s| (s.span(), s.size.abs().max(1.0), s.state.vertical.is_none())).collect();
    // Where runs start, by their height on the page in steps of [`BAND`]: most gaps have nothing that
    // starts in them, and are passed over without a look at every run.
    const BAND: f64 = 4.0;
    let band = |across: f64| (across / BAND).floor() as i64;
    let mut starts: HashMap<i64, Vec<f64>> = HashMap::new();
    for ((_, start, _, across), ..) in &spans {
        starts.entry(band(*across)).or_default().push(*start);
    }
    starts.values_mut().for_each(|s| s.sort_by(f64::total_cmp));
    let starts_near = |across: f64, size: f64, x: f64, slack: f64| {
        (band(across - size * 0.3)..=band(across + size * 0.3))
            .filter_map(|b| starts.get(&b))
            .any(|s| s.get(s.partition_point(|v| *v < x - slack)).is_some_and(|v| *v <= x + slack))
    };
    // Each run is moved once at most.
    let mut seated = vec![false; out.len()];
    let mut j = 0;
    while j + 1 < out.len() {
        let ((dir, _, a_stop, across), size, upright) = spans[j];
        let ((b_dir, b_start, _, b_across), _, b_upright) = spans[j + 1];
        let same_line = |d: (f64, f64), a: f64| (d.0 - dir.0).abs() < 1e-3 && (d.1 - dir.1).abs() < 1e-3 && (a - across).abs() < size * 0.3;
        let words = |s: &Shown| !s.text.trim().is_empty();
        // The notes of a score (signs of a font's own) are no line of text with a gap in it.
        let read = |s: &Shown| s.text.chars().any(|c| !c.is_whitespace() && !('\u{e000}'..='\u{f8ff}').contains(&c));
        let gap = upright && b_upright && same_line(b_dir, b_across) && b_start - a_stop > size * LEAST_GAP && read(&out[j]) && read(&out[j + 1]);
        let slack = gap_slack(b_start - a_stop, size);
        let filler = (gap && starts_near(across, size, a_stop, slack))
            .then(|| {
                // What is drawn later first: text drawn before the line stays there when it can.
                let mut order = (j + 2..out.len()).chain(0..j);
                order.find(|i| {
                    let (((d, start, stop, a), s, up), run) = (&spans[*i], &out[*i]);
                    !seated[*i]
                        && *up
                        && words(run)
                        // Another numbered paragraph's text, pushed onto this line, stays its own.
                        && run.para.zip(out[j].para).is_none_or(|(a, b)| a == b)
                        && same_line(*d, *a)
                        && (*s / size - 1.0).abs() < 0.5
                        && (start - a_stop).abs() <= slack
                        && stop > start
                        && *stop <= b_start + slack
                })
            })
            .flatten();
        if let Some(r) = filler {
            // With the runs drawn right after it that stand in the gap too (the `]` of a `[` whose
            // reference is the link): the link then goes in the gap they leave in turn.
            let mut end = r + 1;
            while end < out.len()
                && end != j
                && !seated[end]
                && words(&out[end])
                && spans[end].2
                && same_line(spans[end].0.0, spans[end].0.3)
                && spans[end].0.1 >= a_stop - slack
                && spans[end].0.2 <= b_start + slack
            {
                end += 1;
            }
            let runs: Vec<Shown> = out.drain(r..end).collect();
            let moved: Vec<_> = spans.drain(r..end).collect();
            seated.drain(r..end);
            // Taken from before the line, they move it up.
            if r < j {
                j -= end - r;
            }
            seated.splice(j + 1..j + 1, std::iter::repeat_n(true, runs.len()));
            out.splice(j + 1..j + 1, runs);
            spans.splice(j + 1..j + 1, moved);
        }
        j += 1;
    }
}

/// Takes numbered text out of a marked paragraph (`/P`) that a rewrite wrote around the text of
/// several. It marks a paragraph from its first run to its last, and the page may draw others
/// between the two (the last a link, drawn after the page's text): by the region they would all
/// be one paragraph with it, and each in two with its own runs outside the region. There the
/// numbers alone say what is one paragraph.
pub(super) fn leave_mixed_regions(shown: &mut [Shown], ops: &[Op]) {
    // As a rewrite opens one: a file's own region says what belongs together.
    let written = |scope: usize| ops.get(scope).is_some_and(|op| op.is("BMC") && op.name(0) == Some(b"P"));
    // Each region's numbers, one entry for every stretch of text with the same one.
    let mut stretches: Vec<(usize, usize, u64)> =
        shown.iter().filter_map(|s| Some((s.scope.filter(|scope| written(*scope))?, s.op, s.para?))).collect();
    stretches.sort_unstable();
    stretches.dedup_by_key(|(scope, _, id)| (*scope, *id));
    let outside: HashSet<u64> = shown.iter().filter(|s| s.scope.is_none()).filter_map(|s| s.para).collect();
    let several: HashSet<usize> = stretches.windows(2).filter(|w| w[0].0 == w[1].0).map(|w| w[0].0).collect();
    // A number that comes back in a region, or whose paragraph is partly outside it.
    let mut seen: HashSet<(usize, u64)> = HashSet::new();
    let mixed: HashSet<usize> = stretches
        .iter()
        .filter(|(scope, _, id)| !seen.insert((*scope, *id)) || (several.contains(scope) && outside.contains(id)))
        .map(|(scope, ..)| *scope)
        .collect();
    // A number stands before the first operator of its run: what the same text object shows after it
    // goes with it. The text a rewrite has just written has no number yet, and its region says what
    // it is.
    let objects: HashSet<usize> = shown.iter().filter(|s| s.para.is_some()).map(|s| s.bt_op).collect();
    for s in shown {
        if s.scope.is_some_and(|scope| mixed.contains(&scope)) && objects.contains(&s.bt_op) {
            s.scope = None;
        }
    }
}

/// The `TJ` operators of `shown` that jump forward over a gap in which text of another operator
/// stands: a link's words, which the page draws after the line around them. Read as one run, such a
/// line has the gap in its middle and the link is no part of it.
pub(super) fn filled_jumps(shown: &[Shown], ops: &[Op]) -> HashSet<usize> {
    let jumps = |op: usize| {
        ops.get(op).filter(|o| o.is("TJ")).and_then(|o| o.operands.last()?.as_array()).is_some_and(|items| items.iter().any(jumps_forward))
    };
    let flat = |s: &Shown| {
        let (dir, ..) = s.span();
        s.state.vertical.is_none() && s.state.render_mode != 3 && (dir.0 - 1.0).abs() < 1e-3
    };
    let mut out = HashSet::new();
    for run in shown.iter().filter(|s| !s.jumped && flat(s) && jumps(s.op)) {
        let size = run.size.abs().max(1.0);
        let mut gaps = run.ink.windows(2).map(|w| (w[0][2], w[1][0])).filter(|(from, to)| to - from > size * LEAST_GAP);
        let filled = |(from, to): (f64, f64)| {
            let slack = gap_slack(to - from, size);
            shown.iter().any(|s| {
                s.op != run.op
                    && flat(s)
                    && (s.baseline - run.baseline).abs() < size * 0.3
                    && (s.size / size - 1.0).abs() < 0.5
                    && !s.text.trim().is_empty()
                    // A word of it: the operator may itself go on past the gap, over one of its own.
                    && s.ink.iter().any(|w| (w[0] - from).abs() <= slack && w[2] <= to + slack)
            })
        };
        if gaps.any(filled) {
            out.insert(run.op);
        }
    }
    out
}

/// Whether a `TJ` item takes the pen forward over a gap that text may stand in ([`LEAST_GAP`]).
fn jumps_forward(item: &Object) -> bool {
    item.as_f64().is_some_and(|n| n < -1000.0 * LEAST_GAP)
}

/// The narrowest gap in a line, in its size, that text drawn by another operator is looked for in:
/// a comma and its space (the one after a name that is a link), more than a word space.
const LEAST_GAP: f64 = 0.4;

/// How far the text that stands in a gap as wide as `gap` may start from the gap's start or end
/// past its end.
fn gap_slack(gap: f64, size: f64) -> f64 {
    (size * 0.5).min(gap * 0.5)
}

/// A TJ number this large (thousandths of an em) is a jump, not kerning or a word gap.
const JUMP: f64 = 500.0;

/// The parts of a `TJ` that takes the pen back by a jump (a number above [`JUMP`]: the text
/// that goes into the gap is drawn by another operator), split at every jump, each with the
/// number that came before it (the first has none). `None` for a `TJ` that does not jump back,
/// unless it is to be read in parts (`forward`, see [`filled_jumps`]): then it is split where it
/// jumps forward.
fn jump_parts(op: &Op, forward: bool) -> Option<Vec<(Op, Option<f64>)>> {
    if !op.is("TJ") {
        return None;
    }
    let pieces = op.operands.last().and_then(Object::as_array)?;
    let back = pieces.iter().any(|p| p.as_f64().is_some_and(|n| n > JUMP));
    if !back && !forward {
        return None;
    }
    let jumps = |p: &Object, n: f64| if back { n.abs() > JUMP } else { jumps_forward(p) };
    let mut parts: Vec<(Vec<Object>, Option<f64>)> = vec![(Vec::new(), None)];
    for p in pieces {
        match p.as_f64() {
            Some(n) if jumps(p, n) => parts.push((Vec::new(), Some(n))),
            _ => parts.last_mut()?.0.push(p.clone()),
        }
    }
    Some(parts.into_iter().map(|(items, n)| (Op::new("TJ", vec![Object::Array(items)]), n)).collect())
}

fn show_text(op: &Op, i: usize, state: &mut TextRunState<'_>) -> Result<(), EditError> {
    let ts = &mut *state.ts;
    let tm = &mut *state.tm;
    let tlm = &mut *state.tlm;
    let at_bt = state.at_bt;
    let bt = state.bt;
    let marked = state.marked;
    let carry = &mut *state.carry;
    let out = &mut *state.out;
    if matches!(op.op.as_slice(), b"'" | b"\"") {
        if op.is("\"") {
            ts.word_spacing = op.num(0).unwrap_or(ts.word_spacing);
            ts.char_spacing = op.num(1).unwrap_or(ts.char_spacing);
        }
        *tlm = Matrix([1.0, 0.0, 0.0, 1.0, 0.0, -ts.leading]).then(tlm);
        *tm = *tlm;
    }
    let Some((name, m)) = ts.font.clone() else { return Ok(()) };
    // Pieces: strings, and TJ number adjustments.
    let pieces: Vec<Object> = match op.op.as_slice() {
        // A surplus array (`[(A)] [(B)] TJ`) is malformed, but the operator still
        // takes the one immediately before it, as the renderer and every other
        // reader here do (#3569) -- not the first, which a reader counting operands
        // from the front of a surplus list would otherwise take.
        b"TJ" => op.operands.last().and_then(Object::as_array).cloned().unwrap_or_default(),
        _ => op.operands.last().cloned().into_iter().collect(),
    };
    // Tc is already included in the pen advance; TJ may encode tracking instead.
    let tracking = if op.is("TJ") { tj_tracking(&pieces, &m, ts.size, ts.scale, ts.char_spacing * ts.scale) } else { 0.0 };
    // Whether a TJ number came since the last glyph: a junction without one is still a word
    // gap when the run's tracking takes back more than a space's worth of character spacing.
    let mut numbered = false;
    let trm0 = tm.then(&ts.ctm);
    let start = trm0.apply(0.0, ts.rise);
    let mut text = String::new();
    let mut decodable = true;
    let mut x_text = 0.0;
    // Where each character of `text` starts along the run, in text space.
    let mut xs: Vec<f64> = Vec::new();
    // Gives the characters `text` gained since its length was `seen` (bytes) the start `x`:
    // counting only what was added keeps a long run's reading linear.
    let mut seen = 0usize;
    // The code each character of `text` was drawn with ([`NO_CODE`] for a space read from a gap).
    let mut codes: Vec<u32> = Vec::new();
    let mut sync = |text: &str, xs: &mut Vec<f64>, codes: &mut Vec<u32>, x: f64, code: u32| {
        let added = text.get(seen..).map_or(0, |t| t.chars().count());
        seen = text.len();
        xs.extend(std::iter::repeat_n(x, added));
        codes.extend(std::iter::repeat_n(code, added));
    };
    // Vertical text (§9.4.4): the pen moves along y instead, and each glyph is centred
    // on it horizontally; `half` is half the widest glyph.
    let vertical = ts.vertical;
    let (mut y_text, mut half) = (0.0, 0.0_f64);
    // Where each word's glyphs start and end along the run (text space), and whether
    // the next glyph continues the last word.
    let mut words: Vec<(f64, f64)> = Vec::new();
    let mut in_word = false;
    // Whether the text ends in a space read from a gap rather than from a glyph. The run just
    // before may have ended in one: a justified line can be split over `TJ` and `Tj`.
    let mut gap_space = std::mem::take(&mut carry.gap_space);
    let mut glyph_count = 0_usize;
    // The run's width laid out again from its text state, in text space (see `Shown::natural`).
    let drawn_spacing = drawn_state(ts, tracking).char_spacing;
    let mut natural = 0.0;
    // In a typewriter font (a code listing) every glyph is as wide as the last one shown, and a
    // gap of several of them is that many spaces: the listing's indentation survives a rewrite.
    let typewriter = is_typewriter(&m.base_font);
    let mut last_advance = 0.0_f64;
    // How far the last TJ number took the pen back (text space), for the space glyph right after it.
    let mut backup = 0.0_f64;
    for p in &pieces {
        match p {
            Object::String(s) => {
                for (code, len) in m.codes(&s.bytes) {
                    glyph_count = glyph_count.saturating_add(1);
                    let shown = m.text_of(code);
                    let blank = m.is_space(code, len) || shown.as_deref().is_some_and(|t| !t.is_empty() && t.chars().all(char::is_whitespace));
                    // A space glyph right after a gap that read as a space is that space:
                    // LibreOffice stretches a justified line on both sides of each space glyph.
                    let after_gap = std::mem::take(&mut gap_space);
                    let back = std::mem::take(&mut backup);
                    // A space glyph the TJ number before it takes back exactly (a ligature's width
                    // given back and a space drawn over it) is no gap: it is not a space of the text.
                    let cancelled = vertical.is_none()
                        && cancelled_space(m.is_space(code, len), (m.width(code) * ts.size * ts.scale).abs(), back, (ts.size * ts.scale).abs());
                    let after_number = std::mem::take(&mut numbered);
                    if vertical.is_none() && !blank && in_word && !after_number && unmarked_word_gap(&mut text, tracking, ts.size * ts.scale) {
                        in_word = false;
                    }
                    sync(&text, &mut xs, &mut codes, x_text, NO_CODE);
                    match shown {
                        Some(shown) => {
                            let t: &str = glyph_text(&shown, blank, after_gap || cancelled);
                            carry.text_left = carry
                                .text_left
                                .checked_sub(t.len())
                                .ok_or_else(|| EditError::Invalid("the page's text is too large to read".into()))?;
                            text.push_str(t);
                            sync(&text, &mut xs, &mut codes, x_text, code);
                        }
                        None => decodable = false,
                    }
                    let spacing = ts.char_spacing + if m.is_space(code, len) { ts.word_spacing } else { 0.0 };
                    if let Some(w1) = vertical {
                        half = half.max((m.width(code) * ts.size * ts.scale).abs() / 2.0);
                        if !blank {
                            let ink_end = y_text + w1 * ts.size;
                            let (lo, hi) = (y_text.min(ink_end), y_text.max(ink_end));
                            match words.last_mut() {
                                Some(word) if in_word => *word = (word.0.min(lo), word.1.max(hi)),
                                _ => words.push((lo, hi)),
                            }
                        }
                        in_word = !blank;
                        y_text += w1 * ts.size + spacing;
                        continue;
                    }
                    if !blank {
                        let ink_end = x_text + m.width(code) * ts.size * ts.scale;
                        // A negative font size or `Tz` runs the glyphs backwards:
                        // the word is the union of its glyphs, whichever way they go.
                        let (lo, hi) = (x_text.min(ink_end), x_text.max(ink_end));
                        match words.last_mut() {
                            Some(word) if in_word => *word = (word.0.min(lo), word.1.max(hi)),
                            _ => words.push((lo, hi)),
                        }
                    }
                    in_word = !blank;
                    let w = m.width(code) * ts.size + ts.char_spacing + if m.is_space(code, len) { ts.word_spacing } else { 0.0 };
                    x_text += w * ts.scale;
                    last_advance = (m.width(code) * ts.size * ts.scale).abs();
                    natural += (w - ts.char_spacing + drawn_spacing) * ts.scale;
                }
            }
            other => {
                if let Some(n) = other.as_f64() {
                    numbered = true;
                    if vertical.is_some() {
                        // Down by n/1000 em, not scaled by `Tz`.
                        let dy = -n / 1000.0 * ts.size;
                        if -dy > ts.size * 0.2 && !text.ends_with(' ') {
                            text.push(' ');
                            gap_space = true;
                        }
                        if dy.abs() > ts.size.abs() * 0.2 {
                            in_word = false;
                        }
                        y_text += dy;
                        continue;
                    }
                    let dx = -n / 1000.0 * ts.size * ts.scale;
                    backup = if dx < 0.0 { -dx } else { 0.0 };
                    // A large gap inside TJ reads as a space: TeX shrinks a word gap to 0.17 em,
                    // and its kerns stay under a tenth of one.
                    if dx - tracking > (ts.size * ts.scale).abs() * WORD_GAP && !text.ends_with(' ') {
                        let spaces = gap_spaces(typewriter, dx - tracking, last_advance);
                        text.extend(std::iter::repeat_n(' ', spaces));
                        sync(&text, &mut xs, &mut codes, x_text, NO_CODE);
                        gap_space = true;
                    }
                    // A word gap is part of the layout; a smaller number is kerning.
                    if dx - tracking > (ts.size * ts.scale).abs() * WORD_GAP {
                        natural += dx;
                    }
                    // Tracking and kerning keep a word together; a larger jump
                    // ends it (whatever the sign of the size or `Tz`).
                    if dx - tracking > (ts.size * ts.scale).abs() * WORD_GAP || dx - tracking < -(ts.size * ts.scale).abs() * 0.2 {
                        in_word = false;
                    }
                    x_text += dx;
                }
            }
        }
    }
    *tm = Matrix([1.0, 0.0, 0.0, 1.0, x_text, y_text]).then(tm);
    let end = tm.then(&ts.ctm).apply(0.0, ts.rise);
    // The box from `a` to `b` along the run: from descent to ascent across it, or for
    // vertical text, the widest glyph's width centred on the pen.
    let span = |a: f64, b: f64| match vertical {
        Some(_) => [trm0.apply(-half, ts.rise + a), trm0.apply(half, ts.rise + a), trm0.apply(-half, ts.rise + b), trm0.apply(half, ts.rise + b)],
        None => [
            trm0.apply(a, ts.rise + m.descent * ts.size),
            trm0.apply(b, ts.rise + m.descent * ts.size),
            trm0.apply(a, ts.rise + m.ascent * ts.size),
            trm0.apply(b, ts.rise + m.ascent * ts.size),
        ],
    };
    let corners = span(0.0, if vertical.is_some() { y_text } else { x_text });
    let rect = corners.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p.0), b[1].min(p.1), b[2].max(p.0), b[3].max(p.1)]);
    // The same corners along and across the baseline: the run's own box, not its
    // upright bounding box turned (which is wider by the box's height on a slant).
    let dir = direction(&trm0);
    let frame = corners
        .iter()
        .map(|&p| to_frame(dir, p))
        .fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p.0), b[1].min(p.1), b[2].max(p.0), b[3].max(p.1)]);
    let ink = words
        .iter()
        .map(|&(a, b)| {
            span(a, b).iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |r, p| [r[0].min(p.0), r[1].min(p.1), r[2].max(p.0), r[3].max(p.1)])
        })
        .collect();
    let char_x = user_char_x(&xs, &text, vertical.is_some(), &trm0, ts.rise);
    let char_code = user_char_codes(codes, &text);
    let size_user = (trm0.0[2].powi(2) + trm0.0[3].powi(2)).sqrt() * ts.size;
    // A numeric-only TJ adjusts the current text matrix but paints no glyphs.
    // Outside an `/ActualText` replacement it must not create a phantom editable
    // line or enlarge its neighbours' boxes; inside one (such as a space gap in a
    // subset font without a space glyph, #4229) it is part of the span's box and
    // operators when the span also paints glyphs.
    if !marked.actual_text.iter().any(Option::is_some) && !pieces.iter().any(|p| matches!(p, Object::String(s) if !s.bytes.is_empty())) {
        return Ok(());
    }
    out.push(Shown {
        op: i,
        jumped: false,
        starts: None,
        extra_ops: Vec::new(),
        glyph_count,
        // Vertical text: the TJ adjustment that undoes the run is n = -1000 y / size; the
        // preview divides by size × `Tz`, so `Tz` is put back here.
        advance: if vertical.is_some() { y_text * ts.scale } else { x_text },
        natural: vertical.is_none().then(|| natural * trm0.0[0].hypot(trm0.0[1])).filter(|w| w.is_finite()),
        tracking: 0.0,
        tm: Matrix([
            tm.0[0],
            tm.0[1],
            tm.0[2],
            tm.0[3],
            tm.0[4] - x_text * tm.0[0] - y_text * tm.0[2],
            tm.0[5] - x_text * tm.0[1] - y_text * tm.0[3],
        ]),
        state: drawn_state(ts, tracking),
        tlm: *tlm,
        bt_op: at_bt.0,
        bt_state: at_bt.1.clone(),
        text,
        rect,
        frame,
        ink,
        char_x,
        char_code,
        baseline: start.1,
        start_x: start.0,
        end_x: end.0,
        end_y: end.1,
        bt,
        font: name,
        base_font: m.base_font.clone(),
        face: ts.face.clone(),
        letters: ts.letters.clone(),
        size: if size_user > 0.0 { size_user } else { ts.size },
        bold: m.bold,
        italic: m.italic,
        visual_order: m.visual_order,
        decodable,
        scope: marked.regions.last().copied().flatten(),
        paint: Paint { layers: marked.layers.iter().flatten().cloned().collect(), gs: ts.gs.clone(), shape: ts.shape.clone() },
        containers: Vec::new(),
        logical_order: false,
        actual_text: false,
        soft_break: state.soft_break,
        hard_break: state.hard_break,
        soft_gap: state.soft_gap,
        para: state.para.map(|p| p.id),
        settings: state.para.and_then(|p| p.settings),
        blank_after: 0,
        blank_hang: false,
        blank_gap: 0.0,
        rules: Vec::new(),
        highlight: None,
        underline: false,
        strikethrough: false,
        script: marked.scripts.last().copied().filter(|s| *s != TextScript::Normal).unwrap_or_else(|| super::decor::script_of_rise(ts.rise, ts.size)),
    });
    carry.gap_space = gap_space;
    Ok(())
}

/// A `/PCBlank` marker: an empty row a rewrite wrote after the text shown before it. Charged to
/// the page's text budget, as it later becomes a line end in the paragraph.
fn note_blank_row(carry: &mut Carry, out: &mut [Shown], hang: bool, gap: f64) -> Result<(), EditError> {
    carry.text_left = carry.text_left.checked_sub(1).ok_or_else(|| EditError::Invalid("the page's text is too large to read".into()))?;
    if let Some(last) = out.iter_mut().rev().find(|s| s.glyph_count > 0 || s.actual_text) {
        last.blank_after = last.blank_after.saturating_add(1);
        last.blank_hang |= hang;
        last.blank_gap = last.blank_gap.max(gap);
    }
    Ok(())
}

/// The path under construction: its bounding box and points, and the fill rule when `W`/`W*` made
/// it the next clip.
#[derive(Default)]
struct PathRead {
    bounds: Option<[f64; 4]>,
    points: Vec<Pt>,
    clips: Option<bool>,
}

impl PathRead {
    /// Takes in one operator; one that ends a path set to clip narrows `shape` to it.
    fn read(&mut self, op: &Op, ctm: &Matrix, shape: &mut Rc<Shape>) {
        match op.op.as_slice() {
            b"m" | b"l" | b"re" | b"c" | b"v" | b"y" => {
                for (tag, x, y) in path_points(op, ctm) {
                    self.bounds = Some(self.bounds.map_or([x, y, x, y], |b| [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)]));
                    if self.points.len() < MAX_SHAPE_POINTS {
                        self.points.push((tag, x, y));
                    }
                }
            }
            b"W" => self.clips = Some(false),
            b"W*" => self.clips = Some(true),
            b"n" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" => {
                let ended = std::mem::take(self);
                if let (Some(even_odd), Some(b)) = (ended.clips, ended.bounds) {
                    let shape = Rc::make_mut(shape);
                    shape.bounds = Some(shape.bounds.map_or(b, |c| [c[0].max(b[0]), c[1].max(b[1]), c[2].min(b[2]), c[3].min(b[3])]));
                    // A path already in force cannot change the clip, so setting it again keeps the shape.
                    let new_path = (even_odd, ended.points);
                    let known = shape.paths.iter().any(|p| same_path(p, &new_path));
                    shape.partial |= !is_rectangle(&new_path.1, b);
                    if !known && shape.paths.iter().map(|(_, pts)| pts.len()).sum::<usize>() + new_path.1.len() <= MAX_SHAPE_POINTS {
                        shape.paths.push(new_path);
                    } else {
                        shape.partial |= !known;
                    }
                }
            }
            _ => {}
        }
    }
}

pub(super) fn interpret(
    doc: &Document,
    ops: &[Op],
    resources: &Dict,
    cache: &mut HashMap<Vec<u8>, CachedFont>,
    carry: &mut Carry,
    mut invoked: Option<&mut Vec<Invocation>>,
    // `Some(properties)`: read `/ActualText`, looking named property lists up in `properties`.
    logical_text: Option<&Dict>,
) -> Result<Vec<Shown>, EditError> {
    let (mut held_fonts, mut held_states, none) = (None, None, Dict::new());
    let fonts_res = super::resource_dict(doc, resources, b"Font", &mut held_fonts).unwrap_or(&none);
    let states = super::resource_dict(doc, resources, b"ExtGState", &mut held_states).unwrap_or(&none);
    let mut out: Vec<Shown> = Vec::new();
    let mut by_font: HashMap<pdfcraft_cos::ObjRef, CachedFont> = HashMap::new();
    let mut ts = carry.ts.clone();
    let mut at_bt = (0usize, ts.clone());
    let mut stack: Vec<(Ts, Matrix, Matrix)> = std::mem::take(&mut carry.stack);
    let (mut tm, mut tlm) = (Matrix::IDENTITY, Matrix::IDENTITY);
    let mut bt = 0usize;
    let mut marked = MarkedContent {
        scopes: carry.scopes.clone(),
        regions: std::mem::take(&mut carry.marked),
        layers: std::mem::take(&mut carry.layers),
        ..MarkedContent::default()
    };
    let mut path = PathRead::default();
    // A rewrite names a wrap (`/PCSoft`) or a break it kept (`/PCHard`) in an empty marker
    // before the next line. Neither name is a paragraph region, so it does not change scope.
    let mut soft_break = false;
    let mut hard_break = false;
    // The paragraph number a `/PCPara` marker gives the text shown next.
    let mut para: Option<super::ids::Label> = None;
    // `/PCSoft`'s `/N` property: how many separator characters the wrap consumed. A `/PCSoft`
    // with no properties dict (a file saved before this was tracked, or by another writer) reads
    // as 1, the single space a rejoin always used before #2529.
    let mut soft_gap = 1usize;
    // A pending path of `x y w h re`s, and whether a `W`/`W*` has marked it as the path that `n`
    // turns into the new clip (ISO 32000-2 §8.5.4) -- the common "set a rectangular clip" idiom.
    // The path is `Some(None)` once one of its rectangles can't be read, and then clips nothing.
    // Each rectangle is a part of the clip; a path of more than `MAX_CLIP_PARTS` keeps the box
    // around them, which still holds them all. Any other operator between `re` and `n` ends the
    // idiom: the clip is not read then.
    let mut pending_clip: Option<Option<Vec<[f64; 4]>>> = None;
    let mut clip_pending = false;
    let mut rules = super::decor::RuleReader::default();
    let mut highlights = super::decor::HighlightReader::default();
    for (i, op) in ops.iter().enumerate() {
        rules.read(ops, i, op, &ts);
        highlights.read(ops, i, op, &ts);
        // A gap's space carries only into a `Tj` or `TJ` right after it.
        if !matches!(op.op.as_slice(), b"Tj" | b"TJ") {
            carry.gap_space = false;
        }
        path.read(op, &ts.ctm, &mut ts.shape);
        match op.op.as_slice() {
            b"re" => {
                let rect = op.nums::<4>().map(|[x, y, w, h]| [x.min(x + w), y.min(y + h), x.max(x + w), y.max(y + h)]);
                pending_clip = Some(match (pending_clip.take(), rect) {
                    (None, Some(rect)) => Some(vec![rect]),
                    (Some(Some(mut path)), Some(rect)) => {
                        if path.len() >= MAX_CLIP_PARTS {
                            path = vec![path.iter().fold(rect, |all, r| union(all, *r))];
                        } else {
                            path.push(rect);
                        }
                        Some(path)
                    }
                    _ => None,
                });
            }
            b"W" | b"W*" => clip_pending = pending_clip.is_some(),
            b"n" => {
                if clip_pending && let Some(Some(path)) = pending_clip.take() {
                    // A rectangle past what a matrix can hold leaves the clip unread. One of no
                    // area is a part that shows nothing, so a clip of no area hides everything.
                    let parts: Option<Clip> = path.iter().map(|r| region(&ts.ctm, *r)).collect();
                    if let Some(parts) = parts {
                        let new: Clip = parts.into_iter().filter(|part| !part.is_empty()).collect();
                        ts.clip = Some(match &ts.clip {
                            Some(old) => clip_within(old, &new),
                            None => new,
                        });
                    }
                }
                pending_clip = None;
                clip_pending = false;
            }
            _ => {
                pending_clip = None;
                clip_pending = false;
            }
        }
        match op.op.as_slice() {
            // No depth cap: every `EMC` pops, so a capped push would pair it with the enclosing
            // sequence (#3573). Both stacks stay bounded by the number of operators.
            b"BMC" | b"BDC" => {
                para = super::ids::read(op).or(para);
                if op.name(0) == Some(b"PCSoft") {
                    soft_break = true;
                    hard_break = false;
                    soft_gap = op
                        .operands
                        .get(1)
                        .and_then(Object::as_dict)
                        .and_then(|d| d.get(b"N"))
                        .and_then(Object::as_int)
                        .and_then(|n| usize::try_from(n).ok())
                        .unwrap_or(1);
                    // The marker is untrusted and later expands into spaces during reflow.
                    // Charge it to the same page-wide budget as glyph text, so many individually
                    // small markers cannot multiply the allocation past the limit either.
                    carry.text_left =
                        carry.text_left.checked_sub(soft_gap).ok_or_else(|| EditError::Invalid("the page's text is too large to read".into()))?;
                } else if op.name(0) == Some(b"PCHard") {
                    hard_break = true;
                    soft_break = false;
                } else if op.name(0) == Some(b"PCBlank") {
                    let hang = op.operands.get(1).and_then(Object::as_dict).and_then(|d| d.get(b"Hang")).and_then(Object::as_int) == Some(1);
                    let gap = op
                        .operands
                        .get(1)
                        .and_then(Object::as_dict)
                        .and_then(|d| d.get(b"Gap"))
                        .and_then(Object::as_f64)
                        .filter(|g| g.is_finite() && *g > 0.0)
                        .unwrap_or(0.0);
                    note_blank_row(carry, &mut out, hang, gap)?;
                }
                marked.begin(doc, op, i, logical_text, out.len());
            }
            b"EMC" => {
                marked.end(i, &mut out);
            }
            b"q" => stack.push((ts.clone(), tm, tlm)),
            b"Q" => {
                if let Some(saved) = stack.pop() {
                    (ts, tm, tlm) = saved;
                }
            }
            b"cm" => {
                if let Some(m) = op.nums::<6>() {
                    ts.ctm = Matrix(m).then(&ts.ctm);
                }
            }
            b"BT" => {
                tm = Matrix::IDENTITY;
                tlm = Matrix::IDENTITY;
                bt += 1;
                at_bt = (i, ts.clone());
            }
            b"g" | b"rg" | b"k" | b"cs" => ts.fill = vec![op.clone()],
            b"sc" | b"scn" => {
                ts.fill.retain(|o| o.is("cs"));
                ts.fill.push(op.clone());
            }
            b"G" | b"RG" | b"K" | b"CS" => ts.stroke = vec![op.clone()],
            b"SC" | b"SCN" => {
                ts.stroke.retain(|o| o.is("CS"));
                ts.stroke.push(op.clone());
            }
            b"w" => ts.line_width = op.num(0).filter(|w| w.is_finite()).or(ts.line_width),
            b"d" => ts.dash = dash_pattern(doc, op.operands.first(), op.operands.get(1)).unwrap_or_else(|| ts.dash.clone()),
            b"J" => ts.line_cap = line_cap(doc, op.operands.first()).unwrap_or(ts.line_cap),
            b"Tf" => {
                ts.size = op.num(1).unwrap_or(ts.size);
                if let Some(name) = op.name(0) {
                    let (m, face, vertical, letters) = cache.entry(name.to_vec()).or_insert_with(|| {
                        // Names that refer to one font object share what was built for it: a
                        // thousand aliases of one font are one set of metrics, not a thousand.
                        let font = fonts_res.get(name).and_then(Object::as_ref);
                        if let Some(built) = font.and_then(|r| by_font.get(&r)) {
                            return built.clone();
                        }
                        let build = || {
                            #[cfg(test)]
                            METRICS_BUILT.with(|n| n.set(n.get() + 1));
                            let dict = fonts_res.get(name).and_then(|f| doc.resolve(f).as_dict().cloned());
                            let metrics = dict.as_ref().map_or_else(Metrics::fallback, |d| Metrics::from_dict(doc, d));
                            let vertical = dict.as_ref().map_or(Ok(None), |d| vertical_advance(doc, d).map_err(|e| e.to_string()));
                            let face = dict.filter(is_type3_fallback).map(|_| metrics.base_font.clone());
                            let letters = letter_widths(&metrics);
                            (Rc::new(metrics), face, vertical, letters)
                        };
                        let built: CachedFont = font.map_or_else(build, |r| super::held::font_value(doc, r, &FONTS, build));
                        if let Some(r) = font {
                            by_font.insert(r, built.clone());
                        }
                        built
                    });
                    ts.font = Some((name.to_vec(), m.clone()));
                    ts.face = face.clone();
                    ts.letters = letters.clone();
                    // Which way the glyphs advance is unknown (§9.7.4.3): list the font's text as
                    // horizontal and record why, so editing its lines is refused (not the page).
                    match vertical {
                        Ok(v) => (ts.vertical, ts.unreadable) = (*v, None),
                        Err(e) => (ts.vertical, ts.unreadable) = (None, Some(Rc::from(e.as_str()))),
                    }
                }
            }
            b"Tc" => ts.char_spacing = op.num(0).unwrap_or(0.0),
            b"Tw" => ts.word_spacing = op.num(0).unwrap_or(0.0),
            b"Tz" => ts.scale = op.num(0).unwrap_or(100.0) / 100.0,
            b"TL" => ts.leading = op.num(0).unwrap_or(0.0),
            b"Ts" => ts.rise = op.num(0).unwrap_or(0.0),
            b"Tr" => ts.render_mode = op.operands.first().and_then(Object::as_int).unwrap_or(-1),
            b"gs" => {
                let mut held = None;
                let params = match op.name(0).and_then(|name| states.get(name)) {
                    Some(p) => super::dict_in_place(doc, p, &mut held),
                    None => None,
                };
                if let Some(name) = op.name(0) {
                    let masked = params.and_then(|p| p.get(b"SMask")).is_some_and(|m| doc.resolve(m).as_dict().is_some());
                    select_gs(&mut ts.ext_gstate, name, masked.then_some(ts.ctm.0));
                }
                if let Some(params) = params {
                    ts.gs.apply(doc, params);
                    // `/LW` sets the line width as `w` does (ISO 32000-2 §8.4.5).
                    let lw = params.get(b"LW").and_then(|w| doc.resolve(w).as_f64()).filter(|w| w.is_finite());
                    ts.line_width = lw.or(ts.line_width);
                    let dash = params.get(b"D").map(|d| doc.resolve(d));
                    let dash = dash.as_deref().and_then(Object::as_array);
                    if let Some(d) = dash.and_then(|d| dash_pattern(doc, d.first(), d.get(1))) {
                        ts.dash = d;
                    }
                    ts.line_cap = line_cap(doc, params.get(b"LC")).unwrap_or(ts.line_cap);
                }
            }
            b"Do" => {
                if let (Some(list), Some(name)) = (invoked.as_deref_mut(), op.name(0)) {
                    list.push((i, name.to_vec(), ts.clone()));
                }
            }
            b"Td" | b"TD" => {
                if let Some([x, y]) = op.nums::<2>() {
                    if op.is("TD") {
                        ts.leading = -y;
                    }
                    tlm = Matrix([1.0, 0.0, 0.0, 1.0, x, y]).then(&tlm);
                    tm = tlm;
                }
            }
            b"Tm" => {
                if let Some(m) = op.nums::<6>() {
                    tlm = Matrix(m);
                    tm = tlm;
                }
            }
            b"T*" => {
                tlm = Matrix([1.0, 0.0, 0.0, 1.0, 0.0, -ts.leading]).then(&tlm);
                tm = tlm;
            }
            b"Tj" | b"TJ" | b"'" | b"\"" => {
                let before = out.len();
                let mut state = TextRunState {
                    ts: &mut ts,
                    tm: &mut tm,
                    tlm: &mut tlm,
                    at_bt: &at_bt,
                    bt,
                    marked: &marked,
                    carry,
                    out: &mut out,
                    soft_break,
                    hard_break,
                    soft_gap,
                    para,
                };
                // A TJ that jumps back along its line (a link's text drawn by another operator
                // goes between its words) shows its parts one by one, each where it stands.
                let forward = state.carry.in_parts.contains(&i);
                match jump_parts(op, forward).filter(|_| state.ts.vertical.is_none()) {
                    Some(parts) => {
                        let (first, starts) = (state.out.len(), *state.tm);
                        for (part, n) in &parts {
                            if let Some(n) = n {
                                let dx = -n / 1000.0 * state.ts.size * state.ts.scale;
                                *state.tm = Matrix([1.0, 0.0, 0.0, 1.0, dx, 0.0]).then(state.tm);
                            }
                            show_text(part, i, &mut state)?;
                        }
                        state.out[first..].iter_mut().for_each(|s| (s.jumped, s.starts) = (!forward, Some(starts)));
                    }
                    None => show_text(op, i, &mut state)?,
                }
                // A numeric-only TJ adjustment shows no glyphs and pushes nothing: the break
                // belongs to whichever text-showing operator comes next.
                if out.len() > before {
                    soft_break = false;
                    hard_break = false;
                    soft_gap = 1;
                    para = None;
                }
            }
            _ => {}
        }
    }
    carry.ts = ts;
    carry.stack = stack;
    carry.marked = marked.regions;
    carry.layers = marked.layers;
    out.retain(|s| s.glyph_count > 0 || s.actual_text);
    positioned_tracking(&mut out);
    rules.settle(&mut out);
    highlights.settle(&mut out);
    reading_order(&mut out);
    fill_line_gaps(&mut out);
    assign_containers(&mut out, carry);
    Ok(out)
}

/// The filled panels each piece of text sits in: its `membership`, less a box a highlight's
/// height that only part of the text or of its line is in.
fn assign_containers(out: &mut [Shown], carry: &Carry) {
    for shown in out.iter_mut() {
        shown.containers = carry.containers.membership(shown.rect, &[carry.at.as_slice(), &[shown.op]].concat());
    }
    // A box a highlight's height that does not reach across the text is a highlight behind part
    // of it, as when one `Tj` draws the whole line.
    for shown in out.iter_mut() {
        let rect = shown.rect;
        // Nor is a highlight behind all of it, a box for each row, a panel.
        let highlighted = shown.highlight.is_some();
        shown.containers.retain(|panel| (carry.containers.spans(*panel, rect) && !highlighted) || !carry.containers.hugs(*panel, rect));
    }
    // Text that runs on along its line keeps a box only part of it is in when the box is a
    // panel's height: a highlight padded around one word of the line is not a panel.
    let mut start = 0;
    while start < out.len() {
        let mut end = start + 1;
        while out.get(end).is_some_and(|next| runs_on(&out[end - 1].rect, &next.rect)) {
            end += 1;
        }
        if end - start > 1 {
            // How many of the run's pieces each box holds (`membership` lists a box once per piece),
            // counted in one pass: a hostile page can chain thousands of runs into one line.
            let mut held: HashMap<usize, usize> = HashMap::new();
            for shown in &out[start..end] {
                for panel in &shown.containers {
                    *held.entry(*panel).or_default() += 1;
                }
            }
            for shown in &mut out[start..end] {
                let rect = shown.rect;
                shown.containers.retain(|panel| held.get(panel) == Some(&(end - start)) || !carry.containers.hugs(*panel, rect));
            }
        }
        start = end;
    }
}

/// Whether text in `next` continues `previous` along its line: about the same height across it,
/// and starting at or after it with less than a line's height between them.
fn runs_on(previous: &[f64; 4], next: &[f64; 4]) -> bool {
    let height = (previous[3] - previous[1]).max(next[3] - next[1]);
    let centre = |r: &[f64; 4]| (r[1] + r[3]) / 2.0;
    (centre(previous) - centre(next)).abs() < height / 2.0 && next[0] >= previous[0] && next[0] - previous[2] < height
}
